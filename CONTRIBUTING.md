# Contributing

Linux with Kitty is the main tested setup. Terminal compatibility fixes are welcome; include the terminal and OS you used to check your changes.

## Reporting a bug

Please include:

- Your Linux distribution and terminal name/version.
- The command you ran and the steps to reproduce the problem.
- What you expected and what happened instead.
- Quality, FPS, and renderer settings.
- Any error message.

For playback issues, the video's format, resolution, frame rate, and audio tracks are useful. For export issues, mention whether the same file plays correctly and whether FFmpeg has the `libx264` and `aac` encoders.

## Making changes

Use a separate branch for each fix or feature. Keep existing shortcuts working, and keep the normal playback screen free of permanent panels.

Add a regression check when fixing a bug. Update the README and technical specification when the user-facing behavior changes. In your pull request, explain the problem, the resulting behavior, and how you checked it.

Run these from the project root:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
python3 tests/terminal_smoke.py
python3 tests/install_smoke.py
python3 tests/download_smoke.py
python3 tests/network_smoke.py
```

Terminal tests use the null audio output, so they won't play test tones through the speakers.

URL tests use local fixtures and a controlled downloader; if yt-dlp is installed, they also exercise its real transfer and output templates with a local file. They don't depend on live sites. Check real site links separately when changing extractor options.

The network suite runs local HTTP/HTTPS servers with a temporary test CA, real yt-dlp and mocked HTTPS DNS responses. It checks redirects, CDN hosts, fallback, cancellation and TLS rejection without contacting external sites. Use `ASCII_NETWORK_TESTS_REQUIRED=1` to fail instead of skipping when loopback sockets are unavailable; CI uses this mode. Restricted execution sandboxes may require running this suite from a normal terminal.

## Releases

Update the package version in `Cargo.toml` and `Cargo.lock`, and add the matching version section to `CHANGELOG.md`. After checks pass, tag that commit and push the branch and tag:

```sh
git tag -a v0.3.0 -m 'ASCII Player v0.3.0'
git push origin main v0.3.0
```

The Release workflow runs checks, builds native x86_64 and ARM64 Linux archives on Ubuntu 22.04, checks installation on each runner, then publishes the archives, pinned installer and checksums together. All assets are uploaded to a draft before publication. If a draft upload fails, rerun the workflow for that tag; published releases are not replaced. Manual workflow runs must select a version tag.

To check native packaging locally, use the target matching your machine:

```sh
python3 scripts/package_release.py --target x86_64-unknown-linux-gnu
python3 tests/install_smoke.py
```

The installer tests use temporary directories and mocked downloads of actual archives. They don't change system packages or the user's installed commands. Public binaries should come from the release runners so they keep the documented glibc baseline.
