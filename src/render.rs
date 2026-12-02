use crate::ColorMode;
use std::io::{self, Write};

pub const RAMPS: [&str; 4] = [
    " .:-=+*#%@",
    " .'`^\",:;Il!i~+_-?][}{1)(|\\/tfjrxnuvczXYUJCLQ0OZmwqpdbkhao*#MW&8%B@$",
    " .oO@",
    " 01",
];

pub const KEYS: [&str; 15] = [
    "PLAYBACK HOTKEYS  (? / h: open or close help)",
    "Space: pause / play     Left / Right: seek 5s     0: restart",
    "+ / -: volume    m: mute    q / Ctrl-C: quit",
    "Ctrl-E: export whole video to ASCII MP4    Ctrl-X: cancel export",
    "Up / Down: quality (smaller / larger glyphs; Kitty or Sixel)",
    "l: toggle looping (on by default; --no-loop plays once)",
    "[ / ]: fewer / more columns    a: auto-fit the entire window",
    ", / .: FPS down / up (5-60)",
    "b / B: brightness down / up",
    "n / N: contrast down / up",
    "c: mono / 256 colors / truecolor",
    "g: glyph ramp    i: invert    r: reset tone / ramp",
    "Video auto-fits the window, preserving its aspect ratio.",
    "Resize the terminal to resize the video. Use English keyboard layout.",
    "Show this list from the shell: ascii keys",
];

#[derive(Clone)]
pub struct Settings {
    pub width: Option<u16>,
    pub fps: u16,
    pub color: ColorMode,
    pub brightness: f32,
    pub contrast: f32,
    pub volume: u16,
    pub muted: bool,
    pub invert: bool,
    pub ramp: usize,
    pub custom_ramp: Option<String>,
    pub cell_aspect: f32,
    pub quality: f32,
}

pub fn quality_grid((cols, rows): (u16, u16), quality: f32) -> (u16, u16) {
    let scale = |n| (f32::from(n) * quality).round().clamp(1.0, 4096.0) as u16;
    (scale(cols), scale(rows))
}

pub fn dimensions(
    (cols, rows): (u16, u16),
    requested: Option<u16>,
    aspect: f64,
    cell_aspect: f32,
) -> (u16, u16) {
    let max_w = requested.unwrap_or(cols).min(cols).max(1);
    let max_h = rows.max(1);
    let rows_per_col = f64::from(cell_aspect) / aspect;
    let width = f64::from(max_w)
        .min(f64::from(max_h) / rows_per_col)
        .floor()
        .max(1.0) as u16;
    let height = (f64::from(width) * rows_per_col).round().max(1.0) as u16;
    (width.min(max_w), height.min(max_h))
}

pub(crate) fn adjusted(value: u8, settings: &Settings) -> u8 {
    (((f32::from(value) / 255.0 - 0.5) * settings.contrast + 0.5 + settings.brightness)
        .clamp(0.0, 1.0)
        * 255.0)
        .round() as u8
}

pub(crate) fn glyph(rgb: [u8; 3], ramp: &[u8], invert: bool) -> u8 {
    let luminance =
        (u32::from(rgb[0]) * 2126 + u32::from(rgb[1]) * 7152 + u32::from(rgb[2]) * 722) / 10000;
    let level = if invert { 255 - luminance } else { luminance };
    ramp[level as usize * (ramp.len() - 1) / 255]
}

fn line(out: &mut impl Write, row: u16, text: &str, width: u16) -> io::Result<()> {
    write!(out, "\x1b[{};1H\x1b[0m\x1b[40m\x1b[37m", row + 1)?;
    for c in text.chars().take(usize::from(width.saturating_sub(1))) {
        write!(out, "{c}")?;
    }
    write!(out, "\x1b[K")
}

const HELP_TOP: [&str; 4] = [
    "PLAYBACK HOTKEYS  (? / h: close)",
    "Space: pause/play | Left/Right: seek 5s | 0: restart | l: loop",
    "Up/Down: quality | [/]: width | a: auto-fit | ,/.: FPS",
    "+/-: volume | m: mute | Ctrl-E: export | Ctrl-X: cancel",
];
const HELP_BOTTOM: [&str; 3] = [
    "b/B: brightness | n/N: contrast | c: color | i: invert",
    "g: glyph ramp | r: reset tone/ramp | q/Ctrl-C: quit",
    "English keyboard layout | Resize the window to fit",
];

/// Overlay only the edges, retaining at least one unobstructed video row.
pub fn overlay_lines(
    (cols, rows): (u16, u16),
    help: bool,
    status: &str,
    progress: Option<u8>,
    quality_notice: bool,
) -> Vec<(u16, String)> {
    if rows == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut bottom = false;
    if help {
        let available = usize::from(rows.saturating_sub(1));
        let top_count = HELP_TOP.len().min(available.div_ceil(2));
        let bottom_count = (HELP_BOTTOM.len() + 1).min(available - top_count);
        for (row, text) in HELP_TOP.iter().take(top_count).enumerate() {
            lines.push((row as u16, (*text).to_owned()));
        }
        for (row, text) in HELP_BOTTOM
            .iter()
            .take(bottom_count.saturating_sub(1))
            .enumerate()
        {
            lines.push((rows - bottom_count as u16 + row as u16, (*text).to_owned()));
        }
        bottom = bottom_count > 0;
    }
    if let Some(percent) = progress {
        lines.push((rows - 1, progress_text(cols, percent)));
    } else if bottom {
        lines.push((rows - 1, status.to_owned()));
    } else if quality_notice && !help {
        lines.push((
            rows - 1,
            "Text mode: shrink the terminal font for more detail, or use Kitty/Sixel.".into(),
        ));
    }
    for (_, text) in &mut lines {
        *text = text
            .chars()
            .filter(|c| !c.is_control())
            .take(usize::from(cols.saturating_sub(1)))
            .collect();
    }
    lines
}

pub fn draw_overlays(out: &mut impl Write, cols: u16, lines: &[(u16, String)]) -> io::Result<()> {
    for (row, text) in lines {
        line(out, *row, text, cols)?;
    }
    Ok(())
}

pub fn progress_text(cols: u16, percent: u8) -> String {
    labelled_progress(cols, "Export", percent, true)
}

pub fn labelled_progress(cols: u16, label: &str, percent: u8, cancel_hint: bool) -> String {
    let width = usize::from(cols.saturating_sub(1));
    let percent = percent.min(100);
    let suffix = format!(" {percent:3}%");
    let hint = if cancel_hint && width >= 45 {
        "  Ctrl-X cancel"
    } else {
        ""
    };
    let overhead = label.len() + " []".len() + suffix.len() + hint.len();
    if width <= overhead {
        return format!("{percent}%").chars().take(width).collect();
    }
    let bars = (width - overhead).min(48);
    let filled = bars * usize::from(percent) / 100;
    format!(
        "{label} [{}{}]{suffix}{hint}",
        "#".repeat(filled),
        "-".repeat(bars - filled)
    )
}

pub fn draw(
    out: &mut impl Write,
    pixels: &[u8],
    (width, height): (u16, u16),
    (cols, rows): (u16, u16),
    settings: &Settings,
) -> io::Result<()> {
    // One buffered write per frame; reuse equal colors within each row.
    let mut buf = Vec::with_capacity(pixels.len() * 7 + 2000);
    let left = cols.saturating_sub(width) / 2;
    let top = rows.saturating_sub(height) / 2;
    let ramp = settings
        .custom_ramp
        .as_deref()
        .unwrap_or(RAMPS[settings.ramp])
        .as_bytes();
    for y in 0..height {
        write!(buf, "\x1b[{};{}H", top + y + 1, left + 1)?;
        let mut last = None;
        for x in 0..width {
            let offset = (usize::from(y) * usize::from(width) + usize::from(x)) * 3;
            let rgb = [
                adjusted(pixels[offset], settings),
                adjusted(pixels[offset + 1], settings),
                adjusted(pixels[offset + 2], settings),
            ];
            match settings.color {
                ColorMode::Auto | ColorMode::Truecolor => {
                    // Quantize slightly to reduce escape sequences and terminal work.
                    let color = rgb.map(|v| v / 8 * 8);
                    if last != Some(color) {
                        write!(buf, "\x1b[38;2;{};{};{}m", color[0], color[1], color[2])?;
                        last = Some(color);
                    }
                }
                ColorMode::Ansi => {
                    let color = rgb.map(|v| (u16::from(v) * 5 / 255) as u8);
                    if last != Some(color) {
                        write!(
                            buf,
                            "\x1b[38;5;{}m",
                            16 + u16::from(color[0]) * 36
                                + u16::from(color[1]) * 6
                                + u16::from(color[2])
                        )?;
                        last = Some(color);
                    }
                }
                ColorMode::Mono => {
                    if last.is_none() {
                        write!(buf, "\x1b[37m")?;
                        last = Some([255; 3]);
                    }
                }
            }
            buf.push(glyph(rgb, ramp, settings.invert));
        }
    }
    out.write_all(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn help_occupies_only_edges_and_leaves_the_center_clear() {
        let lines = overlay_lines((80, 24), true, "Playing | Loop: on", None, false);
        assert_eq!(
            lines.iter().map(|(row, _)| *row).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 20, 21, 22, 23]
        );
        for rows in 1..=24 {
            let lines = overlay_lines((20, rows), true, "Loop: on", None, false);
            assert!(lines.len() < usize::from(rows));
            assert!(
                lines
                    .iter()
                    .all(|(row, text)| *row < rows && text.len() <= 19)
            );
        }
        let lines = overlay_lines((80, 24), true, "Loop: on", Some(42), false);
        assert!(lines.last().unwrap().1.starts_with("Export ["));
        assert!(overlay_lines((80, 24), false, "", None, false).is_empty());
    }
    #[test]
    fn progress_fits_tiny_windows_and_reaches_both_endpoints() {
        for cols in 0..=200 {
            for percent in [0, 42, 99, 100, 255] {
                let text = progress_text(cols, percent);
                assert!(text.len() <= usize::from(cols.saturating_sub(1)));
                assert!(text.is_ascii());
            }
        }
        assert!(progress_text(80, 0).contains(&format!("[{}]", "-".repeat(48))));
        assert!(progress_text(80, 100).contains(&format!("[{}]", "#".repeat(48))));
        assert!(progress_text(20, 42).contains("42%"));
        assert_eq!(progress_text(1, 42), "");
    }
    #[test]
    fn aspect_ratio_fits_wide_portrait_and_tiny_terminals() {
        for aspect in [16.0 / 9.0, 9.0 / 16.0, 4.0, 0.2] {
            for size in [(120, 40), (40, 10), (1, 1), (500, 100)] {
                let (w, h) = dimensions(size, None, aspect, 0.5);
                assert!(w >= 1 && w <= size.0.max(1));
                assert!(h >= 1 && h <= size.1.max(1));
                if w > 5 && h > 5 {
                    assert!((f64::from(h) - f64::from(w) * 0.5 / aspect).abs() <= 1.0);
                }
            }
        }
    }
    #[test]
    fn full_window_has_no_reserved_rows_or_default_column_limit() {
        assert_eq!(dimensions((160, 45), None, 16.0 / 9.0, 0.5), (160, 45));
        assert_eq!(dimensions((320, 90), None, 16.0 / 9.0, 0.5), (320, 90));
        assert_eq!(dimensions((320, 90), Some(80), 16.0 / 9.0, 0.5), (80, 23));
    }
    #[test]
    fn quality_increases_glyph_count_in_both_axes() {
        let regular = dimensions(quality_grid((160, 45), 1.0), None, 16.0 / 9.0, 0.5);
        let high = dimensions(quality_grid((160, 45), 2.0), None, 16.0 / 9.0, 0.5);
        assert_eq!(regular, (160, 45));
        assert_eq!(high, (320, 90));
        assert_eq!(
            u32::from(high.0) * u32::from(high.1),
            4 * u32::from(regular.0) * u32::from(regular.1)
        );
        assert_eq!(quality_grid((160, 45), 0.5), (80, 23));
    }
    #[test]
    fn luminance_endpoints_and_inversion() {
        assert_eq!(glyph([0; 3], b" .@", false), b' ');
        assert_eq!(glyph([255; 3], b" .@", false), b'@');
        assert_eq!(glyph([0; 3], b" .@", true), b'@');
        assert_eq!(glyph([0, 255, 0], b"0123456789", false), b'6');
    }
}
