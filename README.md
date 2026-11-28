# ASCII Player

Watch videos as ASCII art in your terminal, with the original audio. Adjust the look while it plays, or press **Ctrl+E** to export an ASCII MP4.

![Bad Apple rendered as ASCII art](assets/preview.png)

*Bad Apple at 1:30, rendered by the player in monochrome at quality 2.*

## Getting started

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

Make sure `~/.local/bin` is in your `PATH`. Then:

```sh
ascii video.mp4
ascii video.mp4 --quality 2
ascii keys
```

## Controls

The video fills the available terminal space and keeps its aspect ratio. Resize the window and the player will adjust. Press `?` for help during playback.

| Key | Action |
| --- | --- |
| Space | Pause / resume |
| Left / Right | Seek back / forward 5 seconds |
| Up / Down | Increase / decrease glyph density |
| `0` | Restart from the beginning |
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
| `?` / `h` | Show / hide help |
| `q` / Ctrl+C | Quit |

Letter shortcuts use the English keyboard layout; uppercase letters require Shift.

## Quality

`--quality` ranges from `0.5` to `4`, with a default of `1`. Up and Down change it in steps of `0.25`.

At quality `2`, the player uses roughly twice as many columns and rows: four times as many characters, each half the size. The video keeps the same size in the window. Changing quality clears any manual `--width` limit.

Quality `1` uses ordinary terminal text. Other values render ASCII glyphs into an image and display it through Kitty graphics. The terminal's font settings stay as they are. The renderer uses the system monospace font, or a TTF/OTF file supplied with `--font`.

```sh
ascii video.mp4 --quality 2 --fps 30
ascii video.mp4 --color mono --width 90
ascii video.mp4 --brightness 0.1 --contrast 1.3
ascii video.mp4 --chars ' .:-=+*#%@' --invert
ascii video.mp4 --quality 1.5 --font /path/to/monospace.ttf
```

For custom character sets, put the darkest character first and the brightest last. A leading space is useful for black areas. `--cell-aspect` adjusts the character width-to-height ratio; the default is `0.5`.

Higher quality takes more processing time. If playback slows down, lower the quality or FPS. Frames are capped at 2400x1600 pixels, and the virtual character grid at 4096 columns and rows.

## Exporting MP4

Set up the picture, then press **Ctrl+E**. The player converts the entire source file from the beginning in the background. You can keep watching.

Output goes into `ascii-exports` next to the input file. For example, `video.mp4` becomes `ascii-exports/video.ascii.mp4`. Further exports get numbered filenames.

To choose another folder:

```sh
ascii video.mp4 --quality 2 --export-dir ~/Videos/ASCII
# Press Ctrl+E during playback.
```

The export uses the picture settings, character grid, FPS, and output size captured when you press Ctrl+E. Later changes to playback won't affect it. Only one export runs at a time.

Progress appears in the window title and the `?` help screen. **Ctrl+X** cancels the export and removes its temporary file. If playback reaches the end first, the player waits for the export to finish. Quitting the player cancels an unfinished export.

The file contains H.264 video and the first source audio track encoded as AAC. Playback volume and mute don't affect the exported audio. Silent inputs produce silent MP4s. FFmpeg must include the `libx264` and `aac` encoders.

Export uses the same glyph rasterizer as the Kitty graphics renderer. In text mode, the export font comes from `--font` or the system monospace font, so it may look different from the terminal's own font. The exported file plays in a regular MP4 player.

## Terminal support

**Linux with Kitty is the tested setup.**

| Environment | Status |
| --- | --- |
| Linux + Kitty | Text and graphics rendering, audio, and quality controls tested |
| Linux + Ghostty / WezTerm | Detected automatically; experimental and not tested with this player |
| Other Linux ANSI terminals | Use `--renderer text --quality 1`; detail is limited by the terminal grid |
| tmux | Automatic graphics rendering is disabled; use text mode |
| macOS | Untested |
| Windows | Unsupported; the current code uses Unix terminal APIs |

Graphics detection uses environment variables rather than a capability query. `--renderer kitty` forces graphics mode in a compatible terminal. In text mode, reducing the terminal's font size gives the player a larger grid to work with.

For audio output problems, try `--audio-output pipewire` or `--audio-output pulse`. Use `ascii --help` for all options.

## How it works

FFprobe reads the file's metadata. FFmpeg decodes small RGB frames, and Rust maps their brightness to ASCII characters while retaining their colors. libmpv plays the audio and provides the playback clock; overdue video frames are skipped to keep up.

```mermaid
flowchart LR
    V[Video file] --> D[FFmpeg decoder]
    D --> R[ASCII renderer]
    R --> T[ANSI text or Kitty graphics]
    V --> A[libmpv audio and clock]
    A -->|playback time| T
    R --> E[Background MP4 export]
    V -->|source audio| E
```

The graphics renderer uploads each new frame into a hidden buffer, then swaps it with the displayed frame in a short synchronized update. The previous frame stays visible during large transfers.

Export runs its own decoder and uses the same ASCII rasterizer. FFmpeg encodes the result, so playback pauses, seeks, and help screens stay out of the saved video.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
python3 tests/terminal_smoke.py
```

Tests cover decoding, audio timing, keyboard controls, resizing, frame presentation, MP4 export, cancellation, and cleanup after errors. Audio tests use `ao=null` and don't play through the speakers.

See the [technical specification](docs/SPEC.md), [contributing guide](CONTRIBUTING.md), and [changelog](CHANGELOG.md).

## License

[MIT](LICENSE).
