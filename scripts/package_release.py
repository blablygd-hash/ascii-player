#!/usr/bin/env python3
"""Package native Linux releases with a pinned installer and SHA-256 manifest."""
import argparse
import gzip
import hashlib
from pathlib import Path
import re
import struct
import subprocess
import tarfile

ROOT = Path(__file__).resolve().parent.parent
TARGETS = {"x86_64-unknown-linux-gnu": 62, "aarch64-unknown-linux-gnu": 183}


def version():
    package = re.search(r"(?ms)^\[package\]\s*(.*?)(?=^\[|\Z)", (ROOT / "Cargo.toml").read_text())[1]
    return re.search(r'^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"$', package, re.MULTILINE)[1]


def stem(tag, target):
    return f"ascii-player-{tag}-{target}"


def package(binary, tag, target, output):
    header = binary.read_bytes()[:20]
    if len(header) < 20 or header[:6] != b"\x7fELF\x02\x01" or struct.unpack("<H", header[18:20])[0] != TARGETS[target]:
        raise ValueError(f"Binary is not a 64-bit Linux executable for {target}")
    actual = subprocess.check_output([str(binary.resolve()), "--version"], text=True).strip()
    if actual != f"ascii-player {tag[1:]}":
        raise ValueError(f"Binary version {actual!r} does not match {tag}")
    name = stem(tag, target)
    destination = output / f"{name}.tar.gz"
    with destination.open("wb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as zipped:
        with tarfile.open(fileobj=zipped, mode="w") as archive:
            for source, filename, mode in [(binary, "ascii-player", 0o755),
                                           (ROOT / "LICENSE", "LICENSE", 0o644),
                                           (ROOT / "README.md", "README.md", 0o644),
                                           (ROOT / "CHANGELOG.md", "CHANGELOG.md", 0o644)]:
                entry = tarfile.TarInfo(f"{name}/{filename}")
                entry.size = source.stat().st_size
                entry.mode = mode
                with source.open("rb") as content:
                    archive.addfile(entry, content)
    return destination


def manifest(output, tag, complete=False):
    archives = sorted(output.glob("*.tar.gz"))
    if complete:
        expected = {f"{stem(tag, target)}.tar.gz" for target in TARGETS}
        if {path.name for path in archives} != expected:
            raise ValueError("Both architecture archives are required before publishing")
    installer = (ROOT / "install.sh").read_text()
    if installer.count("DEFAULT_VERSION=latest\n") != 1:
        raise ValueError("Cannot pin the installer version")
    (output / "install.sh").write_text(installer.replace("DEFAULT_VERSION=latest\n", f"DEFAULT_VERSION={tag}\n"))
    paths = [*archives, output / "install.sh"]
    (output / "SHA256SUMS").write_text("".join(
        f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n" for path in paths))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=TARGETS)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/ascii-player")
    parser.add_argument("--out", type=Path, default=ROOT / "dist")
    parser.add_argument("--tag", default=f"v{version()}")
    parser.add_argument("--manifest-only", action="store_true", help="Combine both archives and pin the installer")
    args = parser.parse_args()
    if args.tag != f"v{version()}":
        parser.error("Release tag must match the version in Cargo.toml")
    args.out.mkdir(parents=True, exist_ok=True)
    if not args.manifest_only:
        if not args.target:
            parser.error("--target is required when packaging a binary")
        print(package(args.binary, args.tag, args.target, args.out))
    manifest(args.out, args.tag, complete=args.manifest_only)


if __name__ == "__main__":
    main()
