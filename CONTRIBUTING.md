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
```

Terminal tests use the null audio output, so they won't play test tones through the speakers.
