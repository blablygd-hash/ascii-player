mod audio;
mod capabilities;
mod download;
mod export;
mod graphics;
mod media;
mod network;
mod render;
mod sixel;
mod terminal;
mod timing;

use audio::Player;
use clap::{Parser, Subcommand, ValueEnum};
use media::{Decoder, MediaInfo};
use render::{Settings, dimensions, quality_grid};
use std::{
    error::Error,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
use terminal::{Key, Terminal};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq)]
pub enum ColorMode {
    Auto,
    Mono,
    Ansi,
    Truecolor,
}

impl ColorMode {
    fn next(self) -> Self {
        match self {
            Self::Auto => Self::Mono,
            Self::Mono => Self::Ansi,
            Self::Ansi => Self::Truecolor,
            Self::Truecolor => Self::Mono,
        }
    }
}

#[derive(Subcommand, Debug)]
enum Action {
    /// Show playback hotkeys without opening a video
    Keys,
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
enum RendererMode {
    Auto,
    Text,
    Kitty,
    Sixel,
}

#[derive(Parser, Debug)]
#[command(
    version,
    subcommand_precedence_over_arg = true,
    subcommand_negates_reqs = true,
    about = "ASCII video playback with audio. Press ? for controls, q to quit."
)]
struct Args {
    /// Local video/GIF or an HTTP(S) URL (YouTube, TikTok, etc.; requires yt-dlp)
    #[arg(required = true)]
    video: Option<PathBuf>,
    #[command(subcommand)]
    action: Option<Action>,
    /// Optional ASCII column limit (default: fit the entire terminal)
    #[arg(short = 'w', long, value_parser = clap::value_parser!(u16).range(20..=500))]
    width: Option<u16>,
    /// ASCII density: 2 gives twice as many columns/rows and half-size glyphs
    #[arg(long, default_value_t = 1.0, value_parser = quality)]
    quality: f32,
    /// Graphics backend (auto probes Kitty and Sixel support)
    #[arg(long, value_enum, default_value = "auto")]
    renderer: RendererMode,
    /// Play once instead of looping (l toggles looping during playback)
    #[arg(long)]
    no_loop: bool,
    /// Monospace TTF/OTF for quality scaling (default: system monospace font)
    #[arg(long)]
    font: Option<PathBuf>,
    /// MP4 export folder (default: ascii-exports beside local input, or in the current directory for URLs)
    #[arg(long)]
    export_dir: Option<PathBuf>,
    /// Rendered frames per second
    #[arg(short = 'f', long, default_value_t = 24, value_parser = clap::value_parser!(u16).range(5..=60))]
    fps: u16,
    #[arg(short = 'c', long, value_enum, default_value = "auto")]
    color: ColorMode,
    /// Brightness, -1 to 1
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true, value_parser = brightness)]
    brightness: f32,
    /// Contrast, 0.1 to 3
    #[arg(long, default_value_t = 1.0, value_parser = contrast)]
    contrast: f32,
    /// Volume, 0 to 100 percent
    #[arg(short = 'v', long, default_value_t = 70, value_parser = clap::value_parser!(u16).range(0..=100))]
    volume: u16,
    /// Start muted (m toggles mute)
    #[arg(long)]
    mute: bool,
    #[arg(long)]
    invert: bool,
    /// Glyph ramp, ordered from dark to light (printable ASCII only)
    #[arg(long, value_parser = ramp)]
    chars: Option<String>,
    /// Terminal cell width/height ratio
    #[arg(long, default_value_t = 0.5, value_parser = cell_aspect)]
    cell_aspect: f32,
    /// mpv audio output, e.g. pipewire, pulse, null (default: auto)
    #[arg(long)]
    audio_output: Option<String>,
    /// URL DNS handling: auto retries DNS failures; system disables recovery; doh uses HTTPS DNS
    #[arg(long, value_enum, default_value = "auto")]
    dns: network::DnsMode,
    /// HTTP(S)/SOCKS proxy for URLs (overrides automatic DNS recovery); empty disables proxies
    #[arg(long, allow_hyphen_values = true)]
    proxy: Option<String>,
}

fn bounded(value: &str, min: f32, max: f32) -> std::result::Result<f32, String> {
    let n = value
        .parse::<f32>()
        .map_err(|_| "Expected a number".to_string())?;
    if n.is_finite() && (min..=max).contains(&n) {
        Ok(n)
    } else {
        Err(format!("Expected a finite value between {min} and {max}"))
    }
}
fn brightness(s: &str) -> std::result::Result<f32, String> {
    bounded(s, -1.0, 1.0)
}
fn contrast(s: &str) -> std::result::Result<f32, String> {
    bounded(s, 0.1, 3.0)
}
fn cell_aspect(s: &str) -> std::result::Result<f32, String> {
    bounded(s, 0.2, 1.2)
}
fn quality(s: &str) -> std::result::Result<f32, String> {
    bounded(s, 0.5, 4.0)
}
fn ramp(s: &str) -> std::result::Result<String, String> {
    if (2..=128).contains(&s.len()) && s.bytes().all(|c| (32..=126).contains(&c)) {
        Ok(s.into())
    } else {
        Err("Use 2–128 printable ASCII characters, dark to light".into())
    }
}

fn main() {
    if let Err(e) = run(Args::parse()) {
        eprintln!("ascii-player: {e}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> Result<()> {
    if matches!(args.action, Some(Action::Keys)) {
        println!("{}", render::KEYS.join("\n"));
        return Ok(());
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("An interactive terminal is required. Run: ascii-player video.mp4".into());
    }
    if std::env::var("TERM").is_ok_and(|term| term == "dumb") {
        return Err(
            "An ANSI-compatible terminal is required (TERM=dumb cannot display animation)".into(),
        );
    }
    let video = args.video.ok_or("Specify a video file: ascii video.mp4")?;
    let mut terminal = Terminal::enter()?;
    let Some(source) = download::resolve(&video, &mut terminal, args.dns, args.proxy.as_deref())?
    else {
        return Ok(());
    };
    let path = source.path.clone();
    let info = MediaInfo::probe(&path)?;
    eprintln!(
        "Opening {}...",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    io::stdout().write_all(b"\x1b[0m\x1b[40m\x1b[2J\x1b[H")?;
    io::stdout().flush()?;
    let mut capabilities = terminal.probe(Duration::from_millis(250))?;
    let backend = select_renderer(
        args.renderer,
        &capabilities,
        capabilities::multiplexer(),
        capabilities
            .screen_pixels(terminal::size(), terminal::pixel_size())
            .is_some(),
    );
    let synchronized = capabilities.synchronized || args.renderer == RendererMode::Kitty;
    let supports_quality = backend != RendererMode::Text;
    let quality_fallback = args.quality != 1.0 && !supports_quality;
    let export_directory = args
        .export_dir
        .unwrap_or_else(|| source.export_directory.clone());
    let mut settings = Settings {
        width: args.width,
        fps: args.fps,
        color: if args.color == ColorMode::Auto {
            if capabilities.kitty {
                ColorMode::Truecolor
            } else {
                capabilities::automatic_color()
            }
        } else {
            args.color
        },
        brightness: args.brightness,
        contrast: args.contrast,
        volume: args.volume,
        muted: args.mute,
        invert: args.invert,
        ramp: 0,
        custom_ramp: args.chars,
        cell_aspect: args.cell_aspect,
        quality: if supports_quality { args.quality } else { 1.0 },
    };
    let mut player = Player::start(
        &path,
        args.audio_output.as_deref(),
        settings.volume,
        settings.muted,
    )?;
    if info.has_audio && player.number("audio-out-params/samplerate")?.is_none() {
        return Err("Cannot open the audio device. Check system audio or try --audio-output pipewire / pulse.".into());
    }
    let mut graphics = if settings.quality != 1.0 {
        Some(graphics_renderer(
            args.font.as_deref(),
            backend,
            synchronized,
            &mut terminal,
        )?)
    } else {
        None
    };
    let mut out = io::stdout().lock();
    terminal::set_title(&mut out, "ASCII Player")?;
    let mut size = terminal::size();
    let mut dims = dimensions(
        quality_grid(size, settings.quality),
        settings.width,
        info.aspect,
        settings.cell_aspect,
    );
    let mut decoder = Decoder::start(&path, 0.0, dims, settings.fps)?;
    let mut frame = decoder.first()?;
    let mut next = None;
    let mut paused = false;
    let mut help = false;
    let mut help_changed = false;
    let mut quality_notice: Option<Instant> =
        quality_fallback.then(|| Instant::now() + Duration::from_secs(3));
    let mut looping = !args.no_loop;
    let mut pass = 1_u64;
    let mut export: Option<export::Job> = None;
    let mut export_reports = Vec::new();
    let mut last_export_progress = Instant::now();
    let mut dirty = true;
    let mut clear_before_draw = false;
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    let mut last_clock = Instant::now() - Duration::from_secs(1);
    let mut presentation = timing::Presentation::default();
    let mut position: f64 = 0.0;
    let mut rendered = 0_u64;
    let started = Instant::now();
    player.set("pause", false)?;

    'playing: loop {
        if terminal::interrupted() {
            break;
        }
        let mut restart = false;
        let mut seek = None;
        if let Some(outcome) = export.as_mut().and_then(export::Job::poll) {
            export = None;
            let export_message = export_outcome(outcome);
            export_reports.push(export_message.clone());
            terminal::set_title(&mut out, &export_message)?;
            out.flush()?;
            // Restore the bottom row even if playback is paused or letterboxed.
            clear_before_draw = true;
            dirty = true;
        }
        if last_export_progress.elapsed() >= Duration::from_millis(500) {
            if let Some(job) = export.as_ref() {
                let export_message = format!("Export {}% | Ctrl-X cancel", job.percent());
                terminal::set_title(&mut out, &export_message)?;
                out.flush()?;
                dirty = true;
            }
            last_export_progress = Instant::now();
        }
        if quality_notice.is_some_and(|until| Instant::now() >= until) {
            quality_notice = None;
            clear_before_draw = true;
            dirty = true;
        }
        for key in terminal.keys()? {
            dirty = true;
            match key {
                Key::Quit => break 'playing,
                Key::Export => {
                    let export_message: String;
                    if export.is_none() {
                        let export_size = terminal::size();
                        let request = export::Request {
                            source: path.clone(),
                            directory: export_directory.clone(),
                            settings: settings.clone(),
                            dims: dimensions(
                                quality_grid(export_size, settings.quality),
                                settings.width,
                                info.aspect,
                                settings.cell_aspect,
                            ),
                            terminal_size: export_size,
                            screen_pixels: capabilities
                                .screen_pixels(export_size, terminal::pixel_size()),
                            font: args.font.clone(),
                            duration: info.duration,
                            has_audio: info.has_audio,
                        };
                        match export::Job::start(request) {
                            Ok(job) => {
                                export = Some(job);
                                export_message = "Export started | Ctrl-X cancel".into();
                            }
                            Err(error) => {
                                export_message = format!("Export error: {error}");
                            }
                        }
                    } else {
                        export_message = "Export already running | Ctrl-X cancel".into();
                    }
                    terminal::set_title(&mut out, &export_message)?;
                    out.flush()?;
                }
                Key::CancelExport => {
                    if let Some(job) = export.as_ref() {
                        job.cancel();
                        let export_message = "Cancelling export...".to_owned();
                        terminal::set_title(&mut out, &export_message)?;
                        out.flush()?;
                    }
                }
                Key::Char(' ') => {
                    paused = !paused;
                    player.set("pause", paused)?;
                }
                Key::Left => seek = Some((position - 5.0).max(0.0)),
                Key::Right => seek = Some((position + 5.0).min((info.duration - 0.05).max(0.0))),
                Key::Up | Key::Down => {
                    if supports_quality {
                        let delta = if key == Key::Up { 0.25 } else { -0.25 };
                        let new_quality = (settings.quality + delta).clamp(0.5, 4.0);
                        if new_quality != settings.quality {
                            if graphics.is_none() {
                                graphics = Some(graphics_renderer(
                                    args.font.as_deref(),
                                    backend,
                                    synchronized,
                                    &mut terminal,
                                )?);
                            }
                            settings.quality = new_quality;
                            settings.width = None;
                            restart = true;
                        }
                    } else {
                        quality_notice = Some(Instant::now() + Duration::from_secs(3));
                    }
                }
                Key::Char('0') => seek = Some(0.0),
                Key::Char('+') | Key::Char('=') => settings.volume = (settings.volume + 5).min(100),
                Key::Char('-') | Key::Char('_') => {
                    settings.volume = settings.volume.saturating_sub(5)
                }
                Key::Char('m') => settings.muted = !settings.muted,
                Key::Char('l') => {
                    looping = !looping;
                    terminal::set_title(
                        &mut out,
                        if looping {
                            "ASCII Player | Loop enabled"
                        } else {
                            "ASCII Player | Loop disabled"
                        },
                    )?;
                }
                Key::Char('c') => settings.color = settings.color.next(),
                Key::Char('i') => settings.invert = !settings.invert,
                Key::Char('g') => {
                    settings.custom_ramp = None;
                    settings.ramp = (settings.ramp + 1) % render::RAMPS.len();
                }
                Key::Char('b') => settings.brightness = (settings.brightness - 0.05).max(-1.0),
                Key::Char('B') => settings.brightness = (settings.brightness + 0.05).min(1.0),
                Key::Char('n') => settings.contrast = (settings.contrast - 0.1).max(0.1),
                Key::Char('N') => settings.contrast = (settings.contrast + 0.1).min(3.0),
                Key::Char('[') => {
                    settings.width =
                        Some(settings.width.unwrap_or(dims.0).saturating_sub(10).max(20));
                    restart = true;
                }
                Key::Char(']') => {
                    settings.width = Some(
                        settings
                            .width
                            .unwrap_or(dims.0)
                            .saturating_add(10)
                            .clamp(20, 500),
                    );
                    restart = true;
                }
                Key::Char('a') => {
                    settings.width = None;
                    restart = true;
                }
                Key::Char(',') => {
                    settings.fps = settings.fps.saturating_sub(5).max(5);
                    restart = true;
                }
                Key::Char('.') => {
                    settings.fps = (settings.fps + 5).min(60);
                    restart = true;
                }
                Key::Char('?') | Key::Char('h') => {
                    help = !help;
                    help_changed = true;
                    clear_before_draw = true;
                }
                Key::Char('r') => {
                    settings.brightness = 0.0;
                    settings.contrast = 1.0;
                    settings.invert = false;
                    settings.ramp = 0;
                    settings.custom_ramp = None;
                }
                _ => {}
            }
            if matches!(key, Key::Char('+' | '=' | '-' | '_' | 'm')) {
                player.set("volume", settings.volume)?;
                player.set("mute", settings.muted)?;
            }
        }
        let new_size = terminal::size();
        if size != new_size {
            size = new_size;
            if backend == RendererMode::Sixel && terminal::pixel_size().is_none() {
                player.set("pause", true)?;
                capabilities = terminal.probe(Duration::from_millis(250))?;
            }
            restart = true;
        }
        if last_clock.elapsed() >= Duration::from_millis(20) {
            position = player.clock()?.unwrap_or(position);
            last_clock = Instant::now();
            if player.eof()? && seek.is_none() {
                if looping {
                    seek = Some(0.0);
                    pass = pass.saturating_add(1);
                    if export.is_none() {
                        terminal::set_title(&mut out, &format!("ASCII Player | Loop {pass}"))?;
                    }
                } else if export.is_none() {
                    break;
                }
            }
        }
        if restart || seek.is_some() {
            player.set("pause", true)?;
            if let Some(target) = seek {
                player.seek(target)?;
            }
            position = player.position()?.unwrap_or(position);
            dims = dimensions(
                quality_grid(size, settings.quality),
                settings.width,
                info.aspect,
                settings.cell_aspect,
            );
            // Drop before spawning: at most one decoder and one bounded frame queue.
            drop(decoder);
            decoder = Decoder::start(&path, position, dims, settings.fps)?;
            frame = decoder.first()?;
            next = None;
            clear_before_draw = true;
            player.set("pause", paused)?;
            presentation = timing::Presentation::default();
            last_clock = Instant::now() - Duration::from_secs(1);
            dirty = true;
        }
        let draw_due =
            last_draw.elapsed() >= Duration::from_secs_f64(1.0 / f64::from(settings.fps));
        if draw_due {
            // Read the audible clock immediately before choosing a frame;
            // cached video time and expensive raster/uploads both cause drift.
            position = player.clock()?.unwrap_or(position);
            dirty |= decoder.advance(
                &mut frame,
                &mut next,
                presentation.target(position, paused),
                settings.fps,
            )?;
        }
        if dirty && draw_due {
            let draw_started = Instant::now();
            let status = format!(
                "{} | Loop: {} | Quality: {:.2} | FPS: {} | Volume: {}%{}",
                if paused { "Paused" } else { "Playing" },
                if looping { "on" } else { "off" },
                settings.quality,
                settings.fps,
                settings.volume,
                if settings.muted { " (muted)" } else { "" },
            );
            let lines = render::overlay_lines(
                size,
                help,
                &status,
                export.as_ref().map(export::Job::percent),
                quality_notice.is_some(),
            );
            if settings.quality != 1.0 {
                let graphics = graphics
                    .as_mut()
                    .ok_or("Graphics renderer is unavailable")?;
                if clear_before_draw {
                    graphics.invalidate_layout();
                }
                let pixels = capabilities.screen_pixels(size, terminal::pixel_size());
                let mut raster = graphics.rasterize(&frame.pixels, dims, size, pixels, &settings);
                if !lines.is_empty() {
                    raster = graphics.with_overlay(
                        raster,
                        size,
                        pixels,
                        &lines,
                        backend == RendererMode::Kitty,
                    );
                }
                if backend == RendererMode::Sixel {
                    sixel::draw(&mut out, &raster, size, pixels, synchronized)?;
                } else {
                    graphics.present(&mut out, &raster, size)?;
                }
            } else {
                let mut update = Vec::new();
                if clear_before_draw {
                    if let Some(graphics) = graphics.as_mut() {
                        if backend == RendererMode::Kitty {
                            graphics::clear(&mut update)?;
                        }
                        graphics.invalidate_layout();
                    }
                    update.extend_from_slice(b"\x1b[2J");
                }
                render::draw(&mut update, &frame.pixels, dims, size, &settings)?;
                render::draw_overlays(&mut update, size.0, &lines)?;
                if synchronized {
                    out.write_all(terminal::BEGIN_UPDATE)?;
                }
                out.write_all(&update)?;
                if synchronized {
                    out.write_all(terminal::END_UPDATE)?;
                }
            }
            if help_changed {
                terminal::set_title(
                    &mut out,
                    if help {
                        "ASCII Player | PLAYBACK HOTKEYS"
                    } else {
                        "ASCII Player"
                    },
                )?;
                help_changed = false;
            }
            out.flush()?;
            presentation.record(draw_started.elapsed());
            rendered += 1;
            dirty = false;
            clear_before_draw = false;
            last_draw = draw_started;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    if let Some(mut job) = export.take() {
        export_reports.push(export_outcome(job.cancel_and_wait()));
    }
    drop(out);
    drop(terminal);
    for report in export_reports {
        eprintln!("{report}");
    }
    eprintln!(
        "Rendered {rendered} frames in {:.1}s",
        started.elapsed().as_secs_f32()
    );
    Ok(())
}

fn select_renderer(
    requested: RendererMode,
    caps: &capabilities::Capabilities,
    multiplexed: bool,
    has_pixels: bool,
) -> RendererMode {
    if requested != RendererMode::Auto {
        return requested;
    }
    if multiplexed {
        RendererMode::Text
    } else if caps.kitty {
        RendererMode::Kitty
    } else if caps.sixel && has_pixels {
        RendererMode::Sixel
    } else {
        RendererMode::Text
    }
}

fn graphics_renderer(
    font: Option<&std::path::Path>,
    backend: RendererMode,
    synchronized: bool,
    terminal: &mut Terminal,
) -> Result<graphics::Graphics> {
    let mut graphics = graphics::Graphics::new(font)?;
    graphics.set_synchronized(synchronized);
    if backend == RendererMode::Sixel {
        terminal.mark_sixel();
    } else {
        terminal.mark_graphics();
    }
    Ok(graphics)
}

fn export_outcome(outcome: export::Outcome) -> String {
    match outcome {
        export::Outcome::Saved(path) => format!("Export saved: {}", path.display()),
        export::Outcome::Cancelled => "Export cancelled; temporary file removed".into(),
        export::Outcome::Failed(error) => format!("Export error: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_selection_uses_replies_and_requires_sixel_geometry() {
        let mut caps = capabilities::Capabilities::default();
        assert_eq!(
            select_renderer(RendererMode::Auto, &caps, false, true),
            RendererMode::Text
        );
        caps.sixel = true;
        assert_eq!(
            select_renderer(RendererMode::Auto, &caps, false, false),
            RendererMode::Text
        );
        assert_eq!(
            select_renderer(RendererMode::Auto, &caps, false, true),
            RendererMode::Sixel
        );
        caps.kitty = true;
        assert_eq!(
            select_renderer(RendererMode::Auto, &caps, false, false),
            RendererMode::Kitty
        );
        assert_eq!(
            select_renderer(RendererMode::Auto, &caps, true, true),
            RendererMode::Text
        );
        assert_eq!(
            select_renderer(RendererMode::Sixel, &caps, true, false),
            RendererMode::Sixel
        );
    }

    #[test]
    fn hotkey_command_and_automatic_default_width() {
        let args = Args::try_parse_from(["ascii", "keys"]).unwrap();
        assert!(matches!(args.action, Some(Action::Keys)));
        assert!(args.video.is_none());
        let args = Args::try_parse_from(["ascii", "video.mp4"]).unwrap();
        assert_eq!(args.video, Some(PathBuf::from("video.mp4")));
        assert_eq!(args.width, None);
        assert!(!args.no_loop);
        assert!(
            Args::try_parse_from(["ascii", "video.mp4", "--no-loop"])
                .unwrap()
                .no_loop
        );
        assert!(Args::try_parse_from(["ascii"]).is_err());
    }
}
