# Technical specification

This document describes the current implementation of ASCII Player 0.2.0.

## Scope

A video player for Linux that displays ASCII animation with source audio and adjustable rendering. It opens local files or downloads HTTP(S) links through yt-dlp, and exports the entire input as an ASCII MP4.

```sh
ascii video.mp4
ascii video.mp4 --quality 2
ascii keys
```

The compiled binary is `ascii-player`. The installation instructions add `ascii` as a symlink to it.

Playback uses local files, including temporarily downloaded URL sources, with a known duration and codecs supported by the installed FFmpeg and libmpv. MP4, MKV, WebM, MOV, AVI and animated GIF have playback integration checks. Input is detected by content, with no extension whitelist. GIF has no audio and uses the ordinary playback clock, seeking and looping. Embedded GIF loop metadata does not override the player's loop controls; export converts one pass to silent MP4.

Duration comes from valid format metadata, then video stream metadata, then stream duration ticks and time base. Invalid or unavailable format duration doesn't hide a usable stream duration. The decoder selects the first video track that isn't cover art. The main use case is a file with a single video track.

## Platform and dependencies

Linux with Kitty is the tested desktop configuration. Automatic detection queries Kitty graphics, primary device attributes (Sixel), pixel dimensions, cell dimensions, and synchronized output mode 2026. It prefers Kitty, then Sixel with known geometry, then ANSI text. Replies are parsed separately from keyboard shortcuts, including fragmented escape sequences. The startup probe is bounded to 250 ms.

Automatic graphics mode is disabled under tmux and GNU screen. `--renderer text|kitty|sixel` overrides detection. Forced Sixel without geometry uses estimated 8x16 pixel cells. Other terminal paths have automated protocol tests, but haven't been checked in their actual GUI applications. macOS is untested. Windows is unsupported because terminal handling uses Unix APIs. Minimum Rust and terminal versions have not been established; builds use current Rust stable.

| Component | Purpose |
| --- | --- |
| Rust / Cargo | Build the application |
| FFprobe | Read video metadata and track information |
| FFmpeg | Decode RGB frames and encode MP4 output |
| libmpv | Audio playback, pause, seek, and the playback clock |
| fontconfig + a monospace font | Find a font for glyph rasterization |
| Python 3 | Run terminal integration tests |

libmpv is loaded dynamically. The `mpv` executable isn't launched for playback. MP4 export needs FFmpeg's `libx264` and `aac` encoders.

Rust dependencies are listed in `Cargo.toml` and pinned in `Cargo.lock`.

## URL sources

An HTTP(S) positional argument is passed to yt-dlp as a literal argument after `--`. Local paths retain their existing handling, including non-UTF-8 paths. URL downloads require a current yt-dlp; YouTube also needs supported EJS components and a JavaScript runtime. Deno is enabled by yt-dlp by default; Node is enabled when the installed yt-dlp exposes `--js-runtimes`.

The player ignores yt-dlp configuration files, selects one playlist item and rejects live streams. yt-dlp chooses formats, downloads source audio/video, and merges separate tracks when necessary. Progress uses machine-readable `--progress-template` output; the final path comes from a JSON-escaped `--print after_move` template. A bounded message channel and bounded lines/diagnostics keep output handling finite. Size estimates, bytes, speed and ETA drive the loading screen; separate audio/video transfers may restart the percentage.

With `--dns auto`, a failed download reporting a DNS error is retried once through a temporary loopback HTTP relay. Ordinary successful downloads and non-DNS errors do not start the relay. The relay resolves each target independently, so redirect and media/CDN hosts receive the same DNS handling. Failed public-name lookups use DNS-over-HTTPS (Cloudflare, then Google on transport/service errors); `--dns doh` starts with DoH and `--dns system` disables recovery. Explicit `--proxy` and nonempty HTTP(S)/ALL_PROXY environment settings take precedence and disable automatic DNS retry. Forced DoH rejects a proxy conflict rather than silently changing that route.

The relay binds only to 127.0.0.1 on an ephemeral port with random per-download HTTP authentication. Credentials are passed through the downloader's proxy environment, removed from forwarded HTTP headers, and never sent to the origin. CONNECT tunnels forward encrypted bytes without TLS termination. Origin and DoH certificate checks remain enabled. Curl queries use HTTPS-only endpoints and fixed bootstrap addresses for resolver hosts, preserving TLS hostname verification even if system DNS is unavailable. EDNS client subnet is disabled. IP literals and known local names/suffixes use system resolution; private/split-DNS installations can select system mode.

Positive DNS answers are validated against the question/type, filtered to actual A/AAAA addresses, bounded and cached for at most their TTL or 300 seconds. Negative results have a short cache; the cache holds at most 256 names. NXDOMAIN from the HTTPS resolver is reported without querying a different provider to override it. The relay limits active connections and header size, bounds DNS, connect and idle waits, and stops its Curl helpers and sockets on cancellation. It writes no system resolver configuration or persistent DNS cache. Socket-restricted environments receive a clear recovery-start error and can use system mode.

Hostname-resolution failures receive a dedicated system/router/VPN DNS diagnostic and show the final error without repeated retry warnings. They do not suggest updating the extractor as a DNS fix. Other downloader errors retain their diagnostic details.

Playback starts after download/postprocessing finishes, reusing the local decoder, audio clock and controls. The loading screen supports resize, `q`, Ctrl+C and handled signals. yt-dlp runs in a separate process group; cancellation or an error stops its downloader, FFmpeg and JavaScript helpers. Both output streams are drained before the child is reaped, preserving the final filename and retaining the group ID during cleanup.

Sources live in a private temporary directory until playback and background exports stop. A reported final filename must resolve to a file inside that directory. The temporary source is removed on exit or failure. URL exports default to `ascii-exports` in the launch directory, so they survive temporary-source deletion. `--export-dir` overrides the output location. There is no persistent download cache, streaming playback before completion, browser-cookie integration or login UI.

## Distribution and installation

Release tags must match `Cargo.toml` (for example `v0.2.0`). GitHub Actions runs the check workflow, then builds native x86_64 and ARM64 GNU/Linux binaries on Ubuntu 22.04 runners for a glibc 2.35 baseline. Each archive contains the executable, README, changelog and MIT license. Architecture and binary version are checked before packaging.

After both builds succeed, a publish job creates a version-pinned `install.sh` and combined `SHA256SUMS`, uploads all assets to a draft release, and publishes it. An already published release isn't overwritten. A failed upload can be retried while the release is still a draft.

The POSIX shell installer detects the operating system, architecture and glibc version, downloads one archive and verifies its SHA-256 before running or installing it. Downloads use HTTPS. It extracts only the expected binary to stdout, checks its version, stages it in the destination filesystem and renames it into place. Download, checksum or validation failures preserve an existing installation. An unrelated `ascii` command in the destination directory is preserved by refusing installation there.

The default destination is `~/.local/bin`, with `ascii` symlinked to `ascii-player`. `--bin-dir` accepts another absolute path, `--version` selects a stable release, and `--install-deps` installs runtime packages using pacman or apt-get, with sudo when needed. Without this flag only the application is installed. Missing PATH configuration is reported at the end. Running the installer again updates the application.

System dependencies remain separate from release archives. Binary releases require glibc 2.35+; musl/Alpine isn't supported by the installer. ARM64 packages receive native packaging and installation checks; the full playback integration suite currently runs on x86_64.

## Playback

- Display one local video at a time, with audio when available.
- Fit the video into the terminal and preserve its aspect ratio, accounting for character cell proportions.
- Resize with the window, including full-screen transitions.
- Keep the normal playback screen free of permanent controls; show hotkeys in top and bottom bands with `h` or `?`.
- Support pause, resume, five-second seeks, and restart.
- Loop by default; `--no-loop` starts in single-pass mode and `l` toggles it during playback.
- Support volume and mute, monochrome, 256 colors, truecolor, brightness, contrast, and density inversion.
- Accept 2-128 printable ASCII characters, ordered from dark to light.
- Restore the terminal and cursor, free graphics buffers, and stop child processes on exit, errors, and handled signals.

The full key map is in the [README](../README.md#controls).

## Rendering

FFprobe provides metadata. FFmpeg scales decoded RGB frames to the character grid. Rust adjusts the pixel colors and maps luminance to a character in the selected ramp.

Help is a display overlay: the video continues updating in the center while the top and bottom bands show controls and current settings. It doesn't pause or resume the player. Layout leaves at least one uncovered row and reduces the number of help lines in short windows. Text mode draws the picture before the bands; Kitty and Sixel use the same bounded display compositor as export progress. Closing help restores the picture and letterboxing. Export always uses the clean video raster, excluding help and progress.

The FPS filter passes the final frame at EOF, preserving very short GIFs even when the chosen output FPS is low.

At quality 1, output is ordinary ANSI text. Other quality values rasterize the ASCII glyphs into RGB images for Kitty graphics or Sixel. The font comes from `fc-match monospace` or `--font`; terminal font settings aren't changed. Text-only terminals fall back to quality 1 and show a brief notice when density controls are requested.

Color defaults to `auto`: a successful Kitty query implies truecolor; otherwise `COLORTERM`, `TERM`, and `TERM_PROGRAM` determine truecolor, 256-color, or monochrome output. `--color mono|ansi|truecolor` overrides it. This color choice is separate from graphics protocol selection.

| Setting | Range / default |
| --- | --- |
| Quality | 0.5-4; default 1; arrow-key step 0.25 |
| FPS | 5-60; default 24; target rate rather than a guaranteed throughput |
| Manual width limit | 20-500 columns; unset by default |
| Brightness | -1 to 1; default 0 |
| Contrast | 0.1-3; default 1 |
| Volume | 0-100%; default 70% |
| Cell width/height ratio | 0.2-1.2; default 0.5 |
| Raster size | Up to 2400x1600 pixels |
| Virtual character grid | Up to 4096 columns and rows |

Quality 2 roughly doubles the grid in each direction, giving four times as many glyphs at half the linear size. The video keeps the same on-screen size. Adjusting quality removes any manual width limit.

The decoder queue holds at most four frames. Playback samples libmpv's `audio-pts` immediately before selecting a frame, accounting for audio output latency rather than following the hidden video's frame-stepped `playback-time`. When the audio clock is unavailable, including silent files, the player falls back to `playback-time`. Frame selection includes a smoothed estimate of the previous render/transfer costs, capped at 250 ms, without lookahead while paused. Terminal display latency beyond the application's writes cannot be measured exactly.

Overdue video frames are dropped. Catch-up allows the decoder up to 5 ms to refill its bounded queue rather than presenting each batch of stale frames after a slow terminal write. Changing the grid or FPS briefly pauses playback while the decoder restarts at the current position and resets the rendering estimate.

Kitty presentation uses two image IDs. Each new image is uploaded to the hidden slot. A frame swap places it and frees the previous image. Uploads happen outside synchronized updates so a slow transfer leaves the previous frame visible. Layout changes clear text cells rather than issuing an erase-display command that would also delete the uploaded image.

Sixel uses a built-in encoder: a 216-color cube plus 40 gray levels, six-pixel bands, and run-length compression. Each image covers the viewport with black letterboxing and uses fixed-origin mode to prevent full-screen scrolling. Pixel geometry comes from the window-size API or terminal replies; Sixel re-queries it on cell-size changes when the API provides no pixel size. Original Sixel display mode is restored on exit. Canvas dimensions are limited to 8192 pixels per axis and encoded frames to 32 MiB.

Synchronized updates are enabled only when reported, or when the user explicitly forces Kitty. Sixel can tear on terminals without synchronization and can require lower FPS because of transfer size.

At EOF with looping enabled, libmpv is paused and seeks to zero; the old FFmpeg decoder is stopped, and a new decoder starts at the same position before audio resumes. Settings, pause state, help, and background exports survive the restart. Looping is not gapless. With looping disabled, EOF exits after any active export completes.

## MP4 export

Ctrl+E starts one background conversion of the entire input from the beginning. The request captures the current picture settings, grid, FPS, font, and output size. Later playback changes don't alter the export.

A separate decoder feeds the same glyph rasterizer used for graphics playback. FFmpeg encodes its RGB frames as H.264 and the first source audio track as AAC. Playback volume and mute don't affect exported audio. Inputs without audio produce MP4 files without an audio track.

Output goes into `ascii-exports` beside a local input, the current directory's `ascii-exports` for a URL source, or a directory set by `--export-dir`. Encoding writes to a temporary file. Only a completed MP4 is published to its final name, and existing files are preserved by choosing a numbered name.

An export-only progress bar overlays the bottom terminal row and updates while playback is paused. It adapts to the window width and disappears on completion, cancellation or failure. Text mode redraws the picture and clears exposed borders; Kitty and Sixel compose the bar into a bounded display canvas, preserving the video placement. Export uses the clean rasterizer, so the bar never appears in the MP4. Progress changes trigger redraws independently of playback frames. The bar also appears in help; progress and the resulting path appear in the window title.

Ctrl+X cancels the conversion and removes the temporary file. Encoding errors are reported without stopping playback. Each export contains one pass, regardless of playback looping. With looping disabled, an active conversion is allowed to finish at playback EOF; explicitly quitting the player cancels it. Sixel's display palette does not quantize the RGB export.

Pipe writes are nonblocking and check cancellation under encoder backpressure. Export frame sizes are padded to even dimensions for yuv420p, and the output duration is limited to the source duration.

## Source layout

| File | Responsibility |
| --- | --- |
| `src/main.rs` | CLI, controls, and playback loop |
| `src/media.rs` | FFprobe, FFmpeg decoding, frame queue, and child cleanup |
| `src/download.rs` | URL resolution, yt-dlp progress, temporary sources and downloader process groups |
| `src/network.rs` | Download-scoped HTTP relay, DNS-over-HTTPS recovery, caching and connection cleanup |
| `src/audio.rs` | libmpv client API wrapper |
| `src/timing.rs` | Bounded rendering-latency estimate for frame presentation |
| `src/render.rs` | Grid sizing, tone adjustment, character mapping, text rendering, and help |
| `src/graphics.rs` | Glyph rasterization and double-buffered graphics presentation |
| `src/sixel.rs` | Palette quantization, Sixel encoding, and full-viewport presentation |
| `src/capabilities.rs` | Terminal reply interpretation, geometry, and automatic color selection |
| `src/export.rs` | Background conversion, progress, cancellation, and output files |
| `src/terminal.rs` | Raw mode, keyboard input, window size, signals, and terminal restoration |
| `install.sh` | Platform detection, release download, checksum verification and installation |
| `scripts/package_release.py` | Native archives, installer version pinning and checksums |
| `scripts/release_notes.py` | Version-specific release notes from the changelog |

## Verification

Rust tests and `tests/terminal_smoke.py` cover:

- Decoding, catch-up beyond the bounded queue, audio-clock pause/seek behavior, a low-FPS regression where video time leads audible audio, and frame alignment with fast/80 ms simulated terminal writes.
- Repeated playback with and without audio, pause across loops, and loop toggling.
- Graphics capability negotiation, color fallback, multiplexers, and unsupported synchronization.
- Sixel decoding through an independent decoder, resizing, letterboxing, and mode restoration.
- Keyboard input, including fragmented escape sequences.
- Window fitting, resizing, and changes in glyph density.
- Live help overlays in text, Kitty and Sixel, with static hotkeys and moving center frames.
- GIF, WebM, MKV, MOV and AVI playback, GIF pause/seek/loop controls, short GIF frames and silent GIF-to-MP4 conversion.
- Full-screen quality-4 transfers that keep a complete frame visible.
- Bounded graphics buffers and cleanup after exit.
- Paths containing spaces and non-ASCII characters.
- MP4 picture, audio, duration, and settings snapshots.
- Silent inputs, odd raster dimensions, and output filename collisions.
- Cancellation under encoder backpressure, export errors, and playback EOF.
- Terminal restoration after decoder failures, Ctrl+C, and SIGTERM.
- URL argument handling, progress with known/unknown sizes, cancellation of downloader helpers and temporary-source cleanup.
- URL export persistence, missing downloader diagnostics, download errors and actual yt-dlp output templates via an offline transfer.
- Loopback HTTP/HTTPS relay tests, redirected CDN names, one DNS retry, backup DoH provider, TLS rejection and cancellation of in-flight DNS helpers.
- Release archive contents, architecture, version and reproducible packaging.
- Installation and updates in paths containing spaces, checksums, failed downloads and command collisions.
- Unsupported platform rejection, version-pinned downloads and optional dependency installation.

Audio tests use the null output. Real audio playback has been checked on the development machine; there is no hardware compatibility matrix.

## Current limits

There is no streaming playback before a URL download completes, playlist navigation, live streams, track selectors, saved presets, GIF export, or Windows support. Binary archives are provided for GNU/Linux x86_64 and ARM64; distribution-specific packages such as DEB, RPM and AUR packages are not provided.

Possible follow-up work includes desktop testing in additional terminals, saved settings, playlists, and GIF export.
