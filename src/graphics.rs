//! Rasterize an ASCII glyph grid, then present it via Kitty graphics.
//! The video is still built from ASCII characters; the terminal's font and
//! grid never change. Raising quality fits smaller glyphs in the same area.
use crate::{
    ColorMode, Result,
    render::{self, Settings},
};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use flate2::{Compression, write::ZlibEncoder};
use std::{
    io::{self, Write},
    path::PathBuf,
    process::Command,
};

pub const IMAGE_ID: u32 = 0x41534349;
const IMAGE_IDS: [u32; 2] = [IMAGE_ID, IMAGE_ID + 1];

pub fn supported() -> bool {
    let term = std::env::var("TERM").unwrap_or_default();
    let program = std::env::var("TERM_PROGRAM")
        .unwrap_or_default()
        .to_lowercase();
    !std::env::var("TMUX").is_ok_and(|s| !s.is_empty())
        && (term == "xterm-kitty" || program == "ghostty" || program == "wezterm")
}

pub fn clear(out: &mut impl Write) -> io::Result<()> {
    for id in IMAGE_IDS {
        delete_image(out, id)?;
    }
    Ok(())
}

fn delete_image(out: &mut impl Write, id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=I,i={id},q=2;\x1b\\")
}

struct Presenter {
    front: Option<u32>,
    clear_canvas: bool,
}

impl Default for Presenter {
    fn default() -> Self {
        Self {
            front: None,
            clear_canvas: true,
        }
    }
}

impl Presenter {
    fn present(
        &mut self,
        out: &mut impl Write,
        encoded: &str,
        raster: (u32, u32),
        display: (u16, u16),
        size: (u16, u16),
    ) -> io::Result<()> {
        // Re-uploading a visible Kitty image deletes all of its placements.
        // Upload into the other ID while the entire front frame stays visible.
        let back = if self.front == Some(IMAGE_IDS[0]) {
            IMAGE_IDS[1]
        } else {
            IMAGE_IDS[0]
        };
        let (w, h) = raster;
        let (display_cols, display_rows) = display;
        let (cols, rows) = size;
        let mut upload = Vec::with_capacity(encoded.len() + encoded.len() / 100 + 256);
        let chunks = encoded.as_bytes().chunks(4096);
        let count = chunks.len();
        for (index, chunk) in chunks.enumerate() {
            if index == 0 {
                write!(
                    upload,
                    "\x1b_Ga=t,f=24,o=z,s={w},v={h},i={back},q=2,m={};",
                    u8::from(index + 1 < count)
                )?;
            } else {
                write!(upload, "\x1b_Gm={};", u8::from(index + 1 < count))?;
            }
            upload.extend_from_slice(chunk);
            upload.extend_from_slice(b"\x1b\\");
        }
        out.write_all(&upload)?;

        // Synchronize only the short placement swap, never the large upload:
        // even a slow transfer must leave the last complete frame on screen.
        let mut commit = Vec::with_capacity(256);
        commit.extend_from_slice(crate::terminal::BEGIN_UPDATE);
        if self.clear_canvas {
            // ED2 also destroys hidden Kitty images, including the just-loaded
            // back buffer. Blank only the text cells; image data must survive.
            commit.extend_from_slice(b"\x1b[0m\x1b[40m");
            let blank = vec![b' '; usize::from(cols)];
            for row in 0..rows {
                write!(commit, "\x1b[{};1H", row + 1)?;
                commit.extend_from_slice(&blank);
            }
        }
        write!(
            commit,
            "\x1b[{};{}H\x1b_Ga=p,i={back},p=1,c={display_cols},r={display_rows},C=1,q=2;\x1b\\",
            (rows - display_rows) / 2 + 1,
            (cols - display_cols) / 2 + 1
        )?;
        if let Some(front) = self.front {
            delete_image(&mut commit, front)?;
        }
        commit.extend_from_slice(crate::terminal::END_UPDATE);
        out.write_all(&commit)?;
        self.front = Some(back);
        self.clear_canvas = false;
        Ok(())
    }
}

pub struct Graphics {
    font: FontArc,
    atlas: Vec<Vec<u8>>,
    cell: (u32, u32),
    presenter: Presenter,
}

pub struct RasterFrame {
    pub pixels: Vec<u8>,
    pub size: (u32, u32),
    pub display: (u16, u16),
}

impl Graphics {
    pub fn new(font_path: Option<&std::path::Path>) -> Result<Self> {
        let path = if let Some(path) = font_path {
            path.to_path_buf()
        } else {
            let output = Command::new("fc-match").args(["-f", "%{file}", "monospace"]).output()
                .map_err(|e| format!("Для качества нужен моноширинный шрифт: установи fontconfig или укажи --font /path/font.ttf: {e}"))?;
            if !output.status.success() {
                return Err("fc-match не смог найти шрифт; укажи --font /path/font.ttf".into());
            }
            PathBuf::from(String::from_utf8(output.stdout)?)
        };
        let font = FontArc::try_from_vec(
            std::fs::read(&path)
                .map_err(|e| format!("Не удалось открыть шрифт {}: {e}", path.display()))?,
        )
        .map_err(|e| format!("Не удалось прочитать шрифт: {e}"))?;
        Ok(Self {
            font,
            atlas: Vec::new(),
            cell: (0, 0),
            presenter: Presenter::default(),
        })
    }

    pub fn invalidate_layout(&mut self) {
        self.presenter.clear_canvas = true;
    }

    fn prepare(&mut self, cell: (u32, u32)) {
        if self.cell == cell {
            return;
        }
        self.cell = cell;
        let (w, h) = cell;
        let height = h as f32;
        let normal = self.font.as_scaled(height);
        let advance = normal.h_advance(normal.glyph_id('@')).max(0.01);
        let scale = PxScale {
            x: height * w as f32 / advance,
            y: height,
        };
        let scaled = self.font.as_scaled(scale);
        self.atlas = (32..=126)
            .map(|ch| {
                let mut mask = vec![0; (w * h) as usize];
                let mut glyph = scaled.scaled_glyph(char::from(ch));
                glyph.position = point(0.0, scaled.ascent());
                if let Some(outline) = self.font.outline_glyph(glyph) {
                    let bounds = outline.px_bounds();
                    outline.draw(|x, y, coverage| {
                        let x = x as i32 + bounds.min.x as i32;
                        let y = y as i32 + bounds.min.y as i32;
                        if x >= 0 && y >= 0 && x < w as i32 && y < h as i32 {
                            mask[(y as u32 * w + x as u32) as usize] =
                                (coverage * 255.0).round() as u8;
                        }
                    });
                }
                mask
            })
            .collect();
    }

    pub fn draw(
        &mut self,
        out: &mut impl Write,
        pixels: &[u8],
        dims: (u16, u16),
        size: (u16, u16),
        screen_pixels: Option<(u32, u32)>,
        settings: &Settings,
    ) -> Result<()> {
        let frame = self.rasterize(pixels, dims, size, screen_pixels, settings);
        let mut compressed = ZlibEncoder::new(Vec::new(), Compression::fast());
        compressed.write_all(&frame.pixels)?;
        let encoded = base64(&compressed.finish()?);
        self.presenter
            .present(out, &encoded, frame.size, frame.display, size)?;
        Ok(())
    }

    /// The same glyph raster is used for terminal graphics and MP4 export.
    pub fn rasterize(
        &mut self,
        pixels: &[u8],
        dims: (u16, u16),
        size: (u16, u16),
        screen_pixels: Option<(u32, u32)>,
        settings: &Settings,
    ) -> RasterFrame {
        let (cols, rows) = size;
        let display_cols = (f32::from(dims.0) / settings.quality)
            .ceil()
            .clamp(1.0, f32::from(cols)) as u16;
        let display_rows = (f32::from(dims.1) / settings.quality)
            .ceil()
            .clamp(1.0, f32::from(rows)) as u16;
        let screen_pixels = screen_pixels.unwrap_or((u32::from(cols) * 8, u32::from(rows) * 16));
        let w = (screen_pixels.0 as f64 * f64::from(display_cols) / f64::from(cols)).max(1.0);
        let h = (screen_pixels.1 as f64 * f64::from(display_rows) / f64::from(rows)).max(1.0);
        // Bound raster memory/work for large monitors without changing placement.
        let scale = (2400.0 / w).min(1600.0 / h).min(1.0);
        let (w, h) = (
            (w * scale).round().max(1.0) as u32,
            (h * scale).round().max(1.0) as u32,
        );
        let pitch_x = w as f32 / f32::from(dims.0);
        let pitch_y = h as f32 / f32::from(dims.1);
        let cell = (
            pitch_x.ceil().max(1.0) as u32,
            pitch_y.ceil().max(1.0) as u32,
        );
        self.prepare(cell);
        let ramp = settings
            .custom_ramp
            .as_deref()
            .unwrap_or(render::RAMPS[settings.ramp])
            .as_bytes();
        let mut rgb = vec![0_u8; (w * h * 3) as usize];
        for y in 0..u32::from(dims.1) {
            let top = (y as f32 * pitch_y).round() as u32;
            let bottom = (((y + 1) as f32 * pitch_y).round() as u32).min(h);
            for x in 0..u32::from(dims.0) {
                let left = (x as f32 * pitch_x).round() as u32;
                let right = (((x + 1) as f32 * pitch_x).round() as u32).min(w);
                let offset = ((y * u32::from(dims.0) + x) * 3) as usize;
                let color = [
                    render::adjusted(pixels[offset], settings),
                    render::adjusted(pixels[offset + 1], settings),
                    render::adjusted(pixels[offset + 2], settings),
                ];
                let ch = render::glyph(color, ramp, settings.invert);
                let mask = &self.atlas[usize::from(ch - 32)];
                let color = match settings.color {
                    ColorMode::Mono => [255; 3],
                    ColorMode::Truecolor => color,
                    ColorMode::Ansi => {
                        color.map(|n| [0, 95, 135, 175, 215, 255][usize::from(n) * 5 / 255])
                    }
                };
                for py in top..bottom {
                    for px in left..right {
                        let coverage = u16::from(mask[((py - top) * cell.0 + px - left) as usize]);
                        let dest = ((py * w + px) * 3) as usize;
                        for c in 0..3 {
                            rgb[dest + c] = (u16::from(color[c]) * coverage / 255) as u8;
                        }
                    }
                }
            }
        }
        RasterFrame {
            pixels: rgb,
            size: (w, h),
            display: (display_cols, display_rows),
        }
    }
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let bits = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        encoded.push(char::from(TABLE[(bits >> 18) as usize]));
        encoded.push(char::from(TABLE[((bits >> 12) & 63) as usize]));
        encoded.push(if chunk.len() > 1 {
            char::from(TABLE[((bits >> 6) & 63) as usize])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(TABLE[(bits & 63) as usize])
        } else {
            '='
        });
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn payload_encoding_handles_tail_padding() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), expected);
        }
    }
}
