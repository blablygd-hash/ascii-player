# Changelog

## Unreleased

## 0.3.0

- Install yt-dlp and curl with `--install-deps`, plus Deno on Arch Linux.
- Synchronize ASCII frames to the audible audio timestamp, compensate for rendering/transfer time, and catch up after slow frames without replaying the decoder backlog.
- Retry DNS failures through a download-scoped DNS-over-HTTPS relay, including redirects and CDN hosts, without changing system DNS.
- Add `--dns auto|system|doh`, proxy selection, DNS caching and loopback HTTP/HTTPS recovery checks.
- Diagnose DNS lookup failures separately from video/extractor errors and condense repeated retry warnings.
- Play HTTP(S) links through yt-dlp, including YouTube/TikTok links supported by the installed extractor.
- Show temporary download progress, allow cancellation, clean downloaded sources and retain exported MP4s.
- Keep video playing behind `h` / `?` help, with hotkeys at the top and bottom of the window.
- Add GIF and other input-format regression checks, short-animation EOF handling, and duration metadata fallbacks.
- Show a temporary MP4 export progress bar in text, Kitty and Sixel playback, including while paused.
- Restore the underlying picture after completion, cancellation or errors; keep the progress bar out of exported files.

## 0.2.0

- Prebuilt Linux x86_64 and ARM64 archives with a one-command installer.
- SHA-256 verification, atomic binary updates, and optional runtime dependency installation.
- Automated GitHub Releases after checks and native builds on both architectures.
- Loop playback by default, with `l` to toggle and `--no-loop` to play once.
- Probe terminal capabilities and choose Kitty graphics, Sixel, or ANSI text automatically.
- Add built-in Sixel output with quality controls, window fitting, and mode restoration.
- Choose terminal colors automatically and fall back to text when graphics are unavailable.
- Use synchronized updates when supported; default to text in tmux and GNU screen.
- Add terminal protocol, Sixel decoder, and looping integration checks.

## 0.1.0

- ASCII video playback with original audio.
- Automatic window fitting without permanent playback panels.
- Adjustable glyph density from 0.5 to 4, with smaller glyphs at higher settings.
- Monochrome, 256-color, and truecolor output.
- Brightness, contrast, inversion, and custom character sets.
- Pause, seek, volume, mute, and `ascii keys` help.
- Background ASCII MP4 export with Ctrl+E, settings snapshots, and Ctrl+X cancellation.
- Double-buffered graphics with synchronized frame swaps.
- Terminal restoration and process cleanup on exit, errors, and signals.
- Rust tests, terminal integration checks, and GitHub Actions CI.

Tested on Linux with Kitty. Other graphics terminals are experimental; Windows is unsupported.
