# ASCII Player

Watch videos as ASCII art in your terminal, with the original audio. Adjust the look while it plays, or press **Ctrl+E** to export an ASCII MP4.

![Bad Apple rendered as ASCII art](assets/preview.png)

*Bad Apple at 1:30, rendered by the player in monochrome at quality 2.*

## Getting started

Install a prebuilt Linux binary with one command:

```sh
curl -fsSL https://github.com/blablygd-hash/ascii-player/releases/latest/download/install.sh | sh -s -- --install-deps
```

This supports **x86_64 and ARM64 with glibc 2.35+**. Rust and Cargo aren't needed. `--install-deps` installs FFmpeg, libmpv, fontconfig, a monospace font, yt-dlp and curl using the system package manager on Arch Linux or Ubuntu/Debian with libmpv2. On Arch it also installs Deno for YouTube support. It uses `sudo` for these packages. Ubuntu 24.04+ and Debian 12+ have libmpv2.

The installer downloads the matching release, verifies its SHA-256 checksum and installs `ascii-player` with an `ascii` symlink in `~/.local/bin`. It needs `curl`, `tar` and `sha256sum`. If that directory isn't in your `PATH`, follow the instruction printed at the end.

Then run:

```sh
ascii video.mp4
ascii video.mp4 --quality 2
ascii video.mp4 --no-loop
ascii animation.gif
ascii "https://www.youtube.com/watch?v=VIDEO_ID"
ascii keys
```

If dependencies are already installed, or you use another distribution, omit `--install-deps`:

```sh
curl -fsSL https://github.com/blablygd-hash/ascii-player/releases/latest/download/install.sh | sh
```

Run the same command again to update. You can also select a version or installation directory:

```sh
curl -fsSL https://github.com/blablygd-hash/ascii-player/releases/download/v0.3.0/install.sh | sh -s -- --bin-dir "$HOME/.local/bin"
```

Archives and `SHA256SUMS` are available on the [Releases page](https://github.com/blablygd-hash/ascii-player/releases). Alpine/musl, macOS and Windows don't have prebuilt releases. To remove a default installation, delete `~/.local/bin/ascii` and `~/.local/bin/ascii-player`.

## Building from source

You'll need Rust and Cargo, FFmpeg (including `ffprobe`), and libmpv. Quality scaling and MP4 export also need fontconfig and a monospace font.

Install the system dependencies:

```sh
# Arch Linux
sudo pacman -S rust ffmpeg mpv fontconfig ttf-dejavu

# Ubuntu 24.04+ / Debian with libmpv2
sudo apt install ffmpeg libmpv2 fontconfig fonts-dejavu-core
# Install Rust and Cargo separately if needed.
```

Build and run:

```sh
git clone https://github.com/blablygd-hash/ascii-player.git
cd ascii-player
cargo build --release --locked
./target/release/ascii-player video.mp4
```

To install the shorter `ascii` command:

```sh
mkdir -p ~/.local/bin
install -m755 target/release/ascii-player ~/.local/bin/ascii-player
ln -s ascii-player ~/.local/bin/ascii
```

Make sure `~/.local/bin` is in your `PATH`.

## Controls

The video fills the available terminal space and keeps its aspect ratio. Resize the window and the player will adjust. Playback loops by default, including the audio. Use `--no-loop` to play once, or press `l` to toggle looping.

Press `?` or `h` to show hotkeys in bands at the top and bottom of the window. Video keeps playing in the middle, with audio and keyboard controls active. Press either key again to hide the bands. Opening or closing help preserves the current pause state. Small windows show a compact subset of the help; `ascii keys` prints the full list.

| Key | Action |
| --- | --- |
| Space | Pause / resume |
| Left / Right | Seek back / forward 5 seconds |
| Up / Down | Increase / decrease glyph density |
| `0` | Restart from the beginning |
| `l` | Toggle looping (on by default) |
| `+` / `-` | Adjust volume |
| `m` | Mute / unmute |
| Ctrl+E | Export the whole video as ASCII MP4 |
| Ctrl+X | Cancel the export |
| `[` / `]` | Decrease / increase the column limit |
| `a` | Remove the column limit and fit the window |
| `,` / `.` | Decrease / increase FPS |
| `b` / `B` | Decrease / increase brightness |
| `n` / `N` | Decrease / increase contrast |
| `c` | Cycle monochrome, 256 colors, and truecolor |
| `g` | Cycle character sets |
| `i` | Invert glyph density |
| `r` | Reset brightness, contrast, inversion, and character set |
| `?` / `h` | Show / hide hotkeys above and below the playing video |
| `q` / Ctrl+C | Quit |

Letter shortcuts use the English keyboard layout; uppercase letters require Shift.

## Input formats

MP4, MKV, WebM, MOV, AVI and animated GIF are covered by playback checks. Other local formats work when the installed FFmpeg and libmpv can decode them and determine their duration. Files are detected by their contents; there is no extension whitelist.

```sh
ascii animation.gif
ascii animation.gif --no-loop
ascii recording.webm --quality 2
ascii movie.mkv
```

GIFs play without audio and use the same pause, seek, quality and loop controls. The player's loop setting controls repetition, including for GIFs marked as infinitely looping. Ctrl+E converts one pass of the GIF to a silent ASCII MP4. Export output is always MP4, regardless of the input format.

## Playing links

Pass a quoted HTTP(S) link in place of a local filename:

```sh
ascii "https://www.youtube.com/watch?v=VIDEO_ID" --quality 2
ascii "https://www.tiktok.com/@USER/video/VIDEO_ID"
ascii "https://example.com/video.mp4"
```

The player uses **yt-dlp** to fetch one video, including its audio, into a temporary directory. A download screen shows progress, transfer speed and ETA when available. Unknown-size downloads show activity and received bytes. Press `q` or Ctrl+C to cancel. Once the file is downloaded and any audio/video merging is complete, the download screen disappears and normal playback starts. Seeking, looping, help and ASCII MP4 export work as with local files.

The downloaded source is removed on exit, cancellation or failure. For online videos, Ctrl+E saves the MP4 in `ascii-exports` under the directory you launched `ascii` from; `--export-dir` overrides it. Saved exports remain after the temporary source is removed. Downloads aren't cached between runs. Playlist links select the first item; live streams aren't supported.

Install a **current yt-dlp** using its [installation guide](https://github.com/yt-dlp/yt-dlp/wiki/Installation). For YouTube, also set up a supported JavaScript runtime and EJS components as described in the [yt-dlp EJS guide](https://github.com/yt-dlp/yt-dlp/wiki/EJS); Deno is recommended, and the player also enables Node on yt-dlp versions supporting it. Distribution packages can lag behind site changes. On Arch, `sudo pacman -S yt-dlp deno` installs the URL dependencies. Local playback doesn't require yt-dlp or a JavaScript runtime.

Site support and availability depend on yt-dlp, the site's current behavior and whether the video is accessible. The player runs yt-dlp with isolated command options, so its user configuration isn't loaded and it doesn't automatically read browser cookies. If a link fails, the error from yt-dlp is reported.

DNS recovery is automatic by default. The first attempt uses the ordinary connection. If it fails specifically because a hostname cannot be resolved, the player retries once through a temporary, authenticated relay on `127.0.0.1`. The relay tries system DNS, then verified DNS-over-HTTPS through Cloudflare, with Google as a backup when the first service cannot be reached. This covers the page, redirects, separate media/CDN hosts and HTTP(S) downloads handled by yt-dlp. It requires `curl` for the HTTPS DNS queries.

```sh
ascii "https://example.com/video"                 # automatic DNS recovery
ascii "https://example.com/video" --dns system    # system DNS only
ascii "https://example.com/video" --dns doh       # HTTPS DNS from the first attempt
ascii "https://example.com/video" --proxy "http://127.0.0.1:PORT"
```

The player never changes the computer's DNS settings or requires administrator privileges for recovery. HTTPS video remains encrypted end to end; certificate verification stays enabled. Only hostnames, not video URLs or cookies, are sent to the public DNS provider. IP addresses, single-label names and known local suffixes such as `.local` and `.lan` continue using system resolution. Answers are cached briefly for this download, with no persistent DNS cache. For private/split-DNS networks, use `--dns system`.

An explicit `--proxy` or proxy environment setting takes priority: automatic recovery won't replace its route. `--proxy ""` disables proxy environment settings and recovery. Forced `--dns doh` cannot be combined with a proxy. The temporary relay closes after download, cancellation or failure. Recovery cannot fix missing permissions, required logins, unavailable videos, or other non-DNS errors.

If the error still says `DNS lookup failed` or `Failed to resolve`, check name resolution in your normal terminal with `getent ahostsv4 www.youtube.com`. A browser may still work because it uses DNS-over-HTTPS or a separate proxy. Updating yt-dlp won't fix a system hostname-resolution failure. Repeated retry warnings are condensed in the final error.

## Quality

`--quality` ranges from `0.5` to `4`, with a default of `1`. Up and Down change it in steps of `0.25`.

At quality `2`, the player uses roughly twice as many columns and rows: four times as many characters, each half the size. The video keeps the same size in the window. Changing quality clears any manual `--width` limit.

Quality `1` uses ordinary terminal text. Other values render ASCII glyphs into an image and display it through Kitty graphics or Sixel. The terminal's font settings stay as they are. The renderer uses the system monospace font, or a TTF/OTF file supplied with `--font`.

The player asks the terminal which graphics protocols it supports. If neither is available, playback uses text at quality `1`. Reducing the terminal font size gives text mode more characters to work with. `--color auto`, the default, chooses truecolor, 256 colors, or monochrome from the terminal's reported graphics support and environment.

```sh
ascii video.mp4 --quality 2 --fps 30
ascii video.mp4 --color mono --width 90
ascii video.mp4 --brightness 0.1 --contrast 1.3
ascii video.mp4 --chars ' .:-=+*#%@' --invert
ascii video.mp4 --quality 1.5 --font /path/to/monospace.ttf
ascii video.mp4 --renderer sixel --quality 2
```

For custom character sets, put the darkest character first and the brightest last. A leading space is useful for black areas. `--cell-aspect` adjusts the character width-to-height ratio; the default is `0.5`.

Higher quality takes more processing time. If playback slows down, lower the quality or FPS. Frames are capped at 2400x1600 pixels, and the virtual character grid at 4096 columns and rows.

## Exporting MP4

Set up the picture, then press **Ctrl+E**. The player converts the entire source file from the beginning in the background. You can keep watching.

For local inputs, output goes into `ascii-exports` next to the input file. For online inputs, it goes into `ascii-exports` in the current directory. For example, `video.mp4` becomes `ascii-exports/video.ascii.mp4`. Further exports get numbered filenames.

To choose another folder:

```sh
ascii video.mp4 --quality 2 --export-dir ~/Videos/ASCII
# Press Ctrl+E during playback.
```

The export uses the picture settings, character grid, FPS, and output size captured when you press Ctrl+E. Later changes to playback won't affect it. Only one export runs at a time.

During conversion, a progress bar with the percentage appears at the bottom of the window, including while playback is paused. It disappears when the export finishes, is cancelled, or fails, and the picture underneath is restored. The bar also appears while help is open; progress and the resulting path appear in the window title. Hotkey bands and the progress bar are never included in the exported MP4.

**Ctrl+X** cancels the export and removes its temporary file. Looping still exports one copy of the whole source. With looping disabled, if playback reaches the end first, the player waits for the export to finish. Quitting the player cancels an unfinished export.

The file contains H.264 video and the first source audio track encoded as AAC. Playback volume and mute don't affect the exported audio. Silent inputs produce silent MP4s. FFmpeg must include the `libx264` and `aac` encoders.

Export uses the same glyph rasterizer as graphics playback. In text mode, the export font comes from `--font` or the system monospace font, so it may look different from the terminal's own font. Sixel playback uses a 256-color palette; the MP4 retains the rasterizer's RGB colors. The exported file plays in a regular MP4 player.

## Terminal support

**Linux with Kitty is the tested desktop setup.** Other terminal paths have automated protocol tests; they still need testing in actual terminal windows.

| Environment | Status |
| --- | --- |
| Linux + Kitty | Text and graphics rendering, audio, and quality controls tested |
| Terminals answering the Kitty graphics query | Graphics and quality controls selected automatically |
| Sixel terminals reporting pixel dimensions | Sixel graphics and quality controls selected automatically |
| Other Linux ANSI terminals | Automatic text fallback; detail is limited by the terminal grid |
| tmux / GNU screen | Automatic text mode; graphics passthrough is not implemented |
| macOS | Untested |
| Windows | Unsupported; the current code uses Unix terminal APIs |

Automatic selection prefers Kitty graphics, then Sixel, then text. It checks replies to protocol queries rather than assuming graphics support from a terminal name. Sixel also needs pixel dimensions, obtained through the terminal or the window-size API. A terminal may require Sixel support to be enabled in its settings.

Use `--renderer text` to force text output. `--renderer kitty` or `--renderer sixel` overrides detection for a compatible terminal. Forced Sixel uses an 8x16 pixel cell estimate if dimensions are unavailable, so fitting may be less accurate. Sixel encoding is built in; no extra runtime library is needed.

Synchronized updates are used when the terminal reports support; forcing Kitty assumes that support. Kitty keeps the previous frame visible during uploads. Sixel sends complete frames, including black borders, without scrolling the screen. Sixel bandwidth can limit FPS, and terminals without synchronized updates may show tearing.

For audio output problems, try `--audio-output pipewire` or `--audio-output pulse`. Use `ascii --help` for all options.

## How it works

For URLs, yt-dlp first downloads the source and merges audio/video when necessary. FFprobe reads the local file's metadata. FFmpeg decodes small RGB frames, and Rust maps their brightness to ASCII characters while retaining their colors. libmpv plays the audio. Frames follow its audible audio timestamp, which accounts for audio output latency, with the video clock as a fallback for silent files. The player compensates for measured rendering/transfer time and skips overdue frames to keep up. Terminal buffering and a slow connection can still limit synchronization accuracy.

```mermaid
flowchart LR
    V[Video file] --> D[FFmpeg decoder]
    D --> R[ASCII renderer]
    R --> T[ANSI text, Kitty graphics, or Sixel]
    V --> A[libmpv audio and clock]
    A -->|playback time| T
    R --> E[Background MP4 export]
    V -->|source audio| E
```

The Kitty renderer uploads each new frame into a hidden buffer, then swaps it with the displayed frame. The previous frame stays visible during large transfers. The Sixel renderer converts the same raster to a 256-color palette and run-length encodes it.

At the end of each loop, the player seeks libmpv to zero and starts a fresh video decoder. Both use the same playback position again; the audio doesn't loop independently of the picture. There is a brief restart between passes, so looping is not gapless.

Export runs its own decoder and uses the same ASCII rasterizer. FFmpeg encodes the result, so playback pauses, seeks, and help screens stay out of the saved video.

## Development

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

Tests cover decoding, audio timing, looping, terminal capability replies, keyboard controls, resizing, frame presentation, MP4 export, cancellation, cleanup after errors, and offline installation of actual release archives. URL checks cover progress, downloader/helper cancellation, temporary source cleanup and saved exports. When yt-dlp is installed, an offline transfer through its actual CLI checks the progress and final-path protocol. Network integration checks use loopback HTTP/HTTPS servers, real yt-dlp and mocked DoH replies to check DNS recovery, a backup provider, redirects and TLS validation. They need yt-dlp, OpenSSL and permission to open local sockets; restricted sandboxes skip these checks, and CI requires them. These tests don't contact YouTube or TikTok. Audio tests use `ao=null` and don't play through the speakers. Install `libsixel-bin` (or `libsixel` on Arch) to also check Sixel output with the independent `sixel2png` decoder; CI includes it.

See the [technical specification](docs/SPEC.md), [contributing guide](CONTRIBUTING.md), and [changelog](CHANGELOG.md).

## License

[MIT](LICENSE).
