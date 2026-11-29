#!/usr/bin/env python3
"""Install actual release archives offline; never touch the user's installation."""
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
BINARY = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release/ascii-player"
spec = importlib.util.spec_from_file_location("packaging", ROOT / "scripts/package_release.py")
packaging = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packaging)
TAG = f"v{packaging.version()}"
TARGET = {"x86_64": "x86_64", "aarch64": "aarch64"}[platform.machine()] + "-unknown-linux-gnu"


class InstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory(prefix="ascii-release-tests-")
        cls.root = Path(cls.temporary.name)
        cls.prepared = cls.root / "prepared"
        cls.prepared.mkdir()
        cls.archive = packaging.package(BINARY, TAG, TARGET, cls.prepared)
        packaging.manifest(cls.prepared, TAG)

    @classmethod
    def tearDownClass(cls):
        cls.temporary.cleanup()

    def setUp(self):
        self.case = Path(tempfile.mkdtemp(dir=self.root))
        self.assets = self.case / "assets"
        shutil.copytree(self.prepared, self.assets)
        self.commands = self.case / "commands"
        self.commands.mkdir()
        self.destination = self.case / "my programs/bin"
        self.log = self.case / "requests.jsonl"
        self.dep_log = self.case / "packages.txt"
        self.temp = self.case / "downloads"
        self.temp.mkdir()
        self.env = {**os.environ, "PATH": str(self.commands), "TMPDIR": str(self.temp),
                    "TEST_RELEASE_DIR": str(self.assets), "TEST_REQUESTS": str(self.log),
                    "TEST_PACKAGES": str(self.dep_log), "TEST_TAG": TAG,
                    "TEST_ARCH": platform.machine(), "TEST_LIBC": "glibc 2.35", "TEST_SYSTEM": "Linux"}
        for command in ("tar", "gzip", "sha256sum", "mktemp", "install", "readlink", "chmod",
                        "tr", "wc", "awk", "mkdir", "ln", "mv", "rm"):
            (self.commands / command).symlink_to(shutil.which(command))
        self.script("uname", 'case "$1" in -s) printf "%s\\n" "$TEST_SYSTEM";; -m) printf "%s\\n" "$TEST_ARCH";; esac\n')
        self.script("getconf", 'printf "%s\\n" "$TEST_LIBC"\n')
        self.script("id", 'printf "1000\\n"\n')
        self.script("sudo", 'printf "%s\\n" "$*" >> "$TEST_PACKAGES"\n')
        self.script("curl", '''import json, os, shutil, sys
from pathlib import Path
args = sys.argv[1:]
url = args[-1]
with open(os.environ["TEST_REQUESTS"], "a") as log:
    log.write(json.dumps(url) + "\\n")
if url.endswith("/releases/latest"):
    print("https://github.com/blablygd-hash/ascii-player/releases/tag/" + os.environ["TEST_TAG"], end="")
    raise SystemExit(0)
expected = "https://github.com/blablygd-hash/ascii-player/releases/download/" + os.environ["TEST_TAG"] + "/"
if not url.startswith(expected) or os.environ.get("TEST_DOWNLOAD_FAIL"):
    raise SystemExit(22)
source = Path(os.environ["TEST_RELEASE_DIR"]) / url.rsplit("/", 1)[-1]
if not source.is_file():
    raise SystemExit(22)
shutil.copyfile(source, args[args.index("--output") + 1])
''', python=True)

    def script(self, name, text, python=False):
        path = self.commands / name
        path.write_text(f"#!{sys.executable if python else '/bin/sh'}\n" + text)
        path.chmod(0o755)

    def run_installer(self, *args, source=False, expected=0):
        # Feed stdin exactly like curl | sh, including during dependency setup.
        script = ROOT / "install.sh" if source else self.assets / "install.sh"
        result = subprocess.run(["/bin/sh", "-s", "--", "--bin-dir", str(self.destination), *args],
                                input=script.read_bytes(), capture_output=True, env=self.env, timeout=15)
        if expected == 0:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(list(self.temp.iterdir()), [], "Download directory leaked")
        if self.destination.exists():
            self.assertEqual(list(self.destination.glob(".ascii-install.*")), [], "Staging directory leaked")
        return result

    def old_install(self):
        self.destination.mkdir(parents=True)
        binary = self.destination / "ascii-player"
        binary.write_bytes(b"previous installation")
        (self.destination / "ascii").symlink_to("ascii-player")
        return binary

    def test_install_update_and_pinned_version(self):
        self.run_installer()
        binary = self.destination / "ascii"
        self.assertTrue(binary.is_symlink())
        self.assertEqual(os.readlink(binary), "ascii-player")
        self.assertEqual(subprocess.check_output([str(binary), "--version"], text=True).strip(), f"ascii-player {TAG[1:]}")
        self.assertIn("PLAYBACK HOTKEYS", subprocess.check_output([str(binary), "keys"], text=True))
        self.run_installer()
        self.assertNotIn("/releases/latest", self.log.read_text())
        self.assertFalse(self.dep_log.exists(), "Dependencies were changed without --install-deps")

    def test_source_installer_resolves_latest_once(self):
        self.run_installer(source=True)
        urls = [json.loads(line) for line in self.log.read_text().splitlines()]
        self.assertEqual(sum(url.endswith("/releases/latest") for url in urls), 1)
        self.assertTrue(all(f"/download/{TAG}/" in url for url in urls[1:]))

    def test_explicit_version_skips_latest_lookup(self):
        self.run_installer("--version", TAG, source=True)
        self.assertNotIn("/releases/latest", self.log.read_text())

    def test_bad_checksum_preserves_existing_installation(self):
        previous = self.old_install()
        with (self.assets / self.archive.name).open("ab") as stream:
            stream.write(b"corrupted download")
        result = self.run_installer(expected=1)
        self.assertIn(b"Checksum verification failed", result.stderr)
        self.assertEqual(previous.read_bytes(), b"previous installation")

    def test_download_failure_preserves_existing_installation(self):
        previous = self.old_install()
        self.env["TEST_DOWNLOAD_FAIL"] = "1"
        self.run_installer(expected=1)
        self.assertEqual(previous.read_bytes(), b"previous installation")

    def test_missing_checksum_is_rejected(self):
        (self.assets / "SHA256SUMS").write_text("f" * 64 + "  different-archive.tar.gz\n")
        self.run_installer(expected=1)
        self.assertFalse(self.destination.exists())

    def test_does_not_replace_someone_elses_ascii_command(self):
        self.destination.mkdir(parents=True)
        command = self.destination / "ascii"
        command.write_text("another program")
        self.run_installer(expected=1)
        self.assertEqual(command.read_text(), "another program")
        self.assertFalse(self.log.exists(), "Collision was detected only after downloading")

    def test_unsupported_systems_stop_before_downloading(self):
        for name, value in (("TEST_SYSTEM", "Darwin"), ("TEST_ARCH", "riscv64"),
                            ("TEST_LIBC", "glibc 2.34"), ("TEST_LIBC", "musl")):
            with self.subTest(name=name, value=value):
                original = self.env[name]
                self.env[name] = value
                self.run_installer(expected=1)
                self.assertFalse(self.log.exists())
                self.env[name] = original

    def test_rejects_invalid_version_paths(self):
        for version in ("v0.2", "v0.2.0/../../oops", "v0.2.0;id", "v0..2", "v0.2.0.1"):
            with self.subTest(version=version):
                self.run_installer("--version", version, expected=1)
                self.assertFalse(self.log.exists())

    def test_archive_paths_are_never_extracted(self):
        data = (self.assets / self.archive.name).read_bytes()
        original = tarfile.open(fileobj=io.BytesIO(data), mode="r:gz")
        malicious = self.assets / self.archive.name
        with tarfile.open(malicious, "w:gz") as archive:
            entry = tarfile.TarInfo("../../escaped")
            entry.size = 5
            archive.addfile(entry, io.BytesIO(b"hello"))
            for entry in original.getmembers():
                archive.addfile(entry, original.extractfile(entry))
        original.close()
        packaging.manifest(self.assets, TAG)
        self.run_installer()
        self.assertFalse((self.case / "escaped").exists())
        self.assertFalse((self.root / "escaped").exists())

    def test_dependency_option_uses_only_the_package_manager(self):
        for manager in ("apt-get", "pacman"):
            with self.subTest(manager=manager):
                self.script(manager, "exit 0\n")
                self.run_installer("--install-deps")
                calls = self.dep_log.read_text()
                if manager == "apt-get":
                    self.assertIn("apt-get update", calls)
                    self.assertIn("libmpv2", calls)
                else:
                    self.assertIn("pacman -S --needed --noconfirm", calls)
                    self.assertIn("ffmpeg mpv fontconfig ttf-dejavu", calls)
                (self.commands / manager).unlink()
                self.dep_log.unlink()

    def test_package_metadata_and_hashes(self):
        with tarfile.open(self.archive, "r:gz") as archive:
            entries = {Path(entry.name).name: entry for entry in archive.getmembers()}
            self.assertEqual(set(entries), {"ascii-player", "LICENSE", "README.md", "CHANGELOG.md"})
            self.assertEqual(entries["ascii-player"].mode, 0o755)
            self.assertEqual(archive.extractfile(entries["ascii-player"]).read(), BINARY.read_bytes())
        for line in (self.prepared / "SHA256SUMS").read_text().splitlines():
            digest, name = line.split("  ")
            self.assertEqual(digest, hashlib.sha256((self.prepared / name).read_bytes()).hexdigest())
        second = self.case / "second"
        second.mkdir()
        rebuilt = packaging.package(BINARY, TAG, TARGET, second)
        self.assertEqual(self.archive.read_bytes(), rebuilt.read_bytes())
        other = next(target for target in packaging.TARGETS if target != TARGET)
        with self.assertRaisesRegex(ValueError, "64-bit Linux"):
            packaging.package(BINARY, TAG, other, second)
        with self.assertRaisesRegex(ValueError, "version"):
            packaging.package(BINARY, "v999.0.0", TARGET, second)
        with self.assertRaisesRegex(ValueError, "Both architecture"):
            packaging.manifest(self.prepared, TAG, complete=True)


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0]], verbosity=2)
