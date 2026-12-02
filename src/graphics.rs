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
    synchronized: bool,
}

impl Default for Presenter {
    fn default() -> Self {
        Self {
            front: None,
            clear_canvas: true,
            synchronized: true,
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
        if self.synchronized {
            commit.extend_from_slice(crate::terminal::BEGIN_UPDATE);
        }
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
        if self.synchronized {
            commit.extend_from_slice(crate::terminal::END_UPDATE);
        }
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
                .map_err(|e| format!("Glyph rendering needs a monospace font. Install fontconfig or use --font /path/font.ttf: {e}"))?;
            if !output.status.success() {
                return Err("fc-match could not find a font; use --font /path/font.ttf".into());
            }
            PathBuf::from(String::from_utf8(output.stdout)?)
        };
        let font = FontArc::try_from_vec(
            std::fs::read(&path)
                .map_err(|e| format!("Cannot open font {}: {e}", path.display()))?,
        )
        .map_err(|e| format!("Cannot parse font: {e}"))?;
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

    pub fn set_synchronized(&mut self, supported: bool) {
        self.presenter.synchronized = supported;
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

    pub fn present(
        &mut self,
        out: &mut impl Write,
        frame: &RasterFrame,
        size: (u16, u16),
    ) -> Result<()> {
        let mut compressed = ZlibEncoder::new(Vec::new(), Compression::fast());
        compressed.write_all(&frame.pixels)?;
        let encoded = base64(&compressed.finish()?);
        self.presenter
            .present(out, &encoded, frame.size, frame.display, size)?;
        Ok(())
    }

    /// Compose UI only for display. Export continues to use the clean raster.
    pub fn with_overlay(
        &self,
        frame: RasterFrame,
        size: (u16, u16),
        screen_pixels: Option<(u32, u32)>,
        lines: &[(u16, String)],
        cell_aligned: bool,
    ) -> RasterFrame {
        let (cols, rows) = (u32::from(size.0).max(1), u32::from(size.1).max(1));
        let (sw, sh) = screen_pixels.unwrap_or((cols * 8, rows * 16));
        let scale = (2400.0 / f64::from(sw.max(1)))
            .min(1600.0 / f64::from(sh.max(1)))
            .min(1.0);
        let w = (f64::from(sw) * scale).round().max(1.0) as u32;
        let h = (f64::from(sh) * scale).round().max(1.0) as u32;
        let vw = (w * u32::from(frame.display.0) / cols).clamp(1, w);
        let vh = (h * u32::from(frame.display.1) / rows).clamp(1, h);
        // Kitty placements begin at whole cells; Sixel centers in pixels.
        let (left, top) = if cell_aligned {
            (
                (cols - u32::from(frame.display.0)) / 2 * w / cols,
                (rows - u32::from(frame.display.1)) / 2 * h / rows,
            )
        } else {
            ((w - vw) / 2, (h - vh) / 2)
        };
        let mut pixels = vec![0; (w * h * 3) as usize];
        for y in 0..vh {
            let sy = y * frame.size.1 / vh;
            for x in 0..vw {
                let sx = x * frame.size.0 / vw;
                let source = ((sy * frame.size.0 + sx) * 3) as usize;
                let dest = (((y + top) * w + x + left) * 3) as usize;
                pixels[dest..dest + 3].copy_from_slice(&frame.pixels[source..source + 3]);
            }
        }
        for (row, text) in lines {
            if u32::from(*row) >= rows {
                continue;
            }
            let bar_top = h * u32::from(*row) / rows;
            let bottom = h * (u32::from(*row) + 1) / rows;
            if bottom == bar_top {
                continue;
            }
            pixels[(bar_top * w * 3) as usize..(bottom * w * 3) as usize].fill(0);
            let height = (bottom - bar_top) as f32;
            let pitch = w as f32 / cols as f32;
            let normal = self.font.as_scaled(height);
            let advance = normal.h_advance(normal.glyph_id('@')).max(0.01);
            let scaled = self.font.as_scaled(PxScale {
                x: height * pitch / advance,
                y: height,
            });
            for (index, ch) in text
                .chars()
                .take(usize::from(size.0.saturating_sub(1)))
                .enumerate()
            {
                let mut glyph = scaled.scaled_glyph(ch);
                glyph.position = point(index as f32 * pitch, bar_top as f32 + scaled.ascent());
                if let Some(outline) = self.font.outline_glyph(glyph) {
                    let bounds = outline.px_bounds();
                    outline.draw(|x, y, coverage| {
                        let x = x as i32 + bounds.min.x as i32;
                        let y = y as i32 + bounds.min.y as i32;
                        if x >= 0 && x < w as i32 && y >= bar_top as i32 && y < bottom as i32 {
                            let dest = ((y as u32 * w + x as u32) * 3) as usize;
                            pixels[dest..dest + 3].fill((coverage * 255.0).round() as u8);
                        }
                    });
                }
            }
        }
        RasterFrame {
            pixels,
            size: (w, h),
            display: size,
        }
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
                    ColorMode::Auto | ColorMode::Truecolor => color,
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

pub(crate) fn base64(bytes: &[u8]) -> String {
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
    fn progress_preserves_kitty_and_sixel_letterbox_origins() {
        let graphics = Graphics::new(None).unwrap();
        for (cell_aligned, origin) in [(true, (0, 10)), (false, (5, 15))] {
            let frame = RasterFrame {
                pixels: vec![64; 80 * 20 * 3],
                size: (80, 20),
                display: (8, 2),
            };
            let lines = vec![(4, render::progress_text(9, 42))];
            let composed =
                graphics.with_overlay(frame, (9, 5), Some((90, 50)), &lines, cell_aligned);
            for y in 0..40 {
                for x in 0..90 {
                    let inside =
                        x >= origin.0 && x < origin.0 + 80 && y >= origin.1 && y < origin.1 + 20;
                    let offset = (y * 90 + x) * 3;
                    assert_eq!(
                        &composed.pixels[offset..offset + 3],
                        &[if inside { 64 } else { 0 }; 3]
                    );
                }
            }
            assert!(composed.pixels[40 * 90 * 3..].iter().any(|v| *v > 0));
        }
    }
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
