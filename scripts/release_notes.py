#!/usr/bin/env python3
"""Read the matching changelog section and append the install command."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parent.parent
tag = sys.argv[1]
if not re.fullmatch(r"v\d+\.\d+\.\d+", tag):
    raise SystemExit("Expected a version tag, e.g. v0.2.0")
text = (ROOT / "CHANGELOG.md").read_text()
match = re.search(rf"(?ms)^## {re.escape(tag[1:])}\s*\n(.*?)(?=^## |\Z)", text)
if not match:
    raise SystemExit(f"Missing changelog section for {tag}")
print(match[1].strip())
print("\nInstall on Linux x86_64 or ARM64 (glibc 2.35+):\n")
print("```sh")
print(f"curl -fsSL https://github.com/blablygd-hash/ascii-player/releases/download/{tag}/install.sh | sh -s -- --install-deps")
print("```\n")
print("`--install-deps` supports Arch and Ubuntu/Debian with libmpv2. Omit it if dependencies are already installed.")
print("\nRust is not required. Runtime dependencies: FFmpeg, libmpv, fontconfig and a monospace font.")
print("\nOnline links need a current yt-dlp and curl. The dependency installer includes both; on Arch it also installs Deno. For YouTube, a supported JavaScript runtime and yt-dlp EJS components are needed; see the README for setup on other distributions.")
