//! Sixel transport for terminals without Kitty graphics. No runtime libsixel
//! dependency: the ASCII RGB raster is quantized and encoded here.
use crate::{Result, graphics::RasterFrame};
use std::io::Write;

pub fn draw(
    out: &mut impl Write,
    frame: &RasterFrame,
    cells: (u16, u16),
    pixels: Option<(u32, u32)>,
    synchronized: bool,
) -> Result<()> {
    let (width, height) = pixels.unwrap_or((u32::from(cells.0) * 8, u32::from(cells.1) * 16));
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(
            "Unsupported Sixel window size; use a smaller window or --renderer text".into(),
        );
    }
    let video_width = (width * u32::from(frame.display.0) / u32::from(cells.0)).max(1);
    let video_height = (height * u32::from(frame.display.1) / u32::from(cells.1)).max(1);
    let left = (width - video_width) / 2;
    let top = (height - video_height) / 2;
    let mut encoded = Vec::with_capacity((width * height / 2) as usize);
    // DECSDM set: fixed origin, no scrolling even at the bottom of a full screen.
    encoded.extend_from_slice(b"\x1b[?80h\x1b[H\x1bP0;1;0q");
    write!(encoded, "\"1;1;{width};{height}")?;
    let mut planes = vec![0_u8; width as usize * 256];
    let mut defined = [false; 256];
    for band in (0..height).step_by(6) {
        planes.fill(0);
        let mut used = [false; 256];
        for y in band..(band + 6).min(height) {
            for x in 0..width {
                let rgb =
                    if x >= left && x < left + video_width && y >= top && y < top + video_height {
                        let sx = (x - left) * frame.size.0 / video_width;
                        let sy = (y - top) * frame.size.1 / video_height;
                        let offset = ((sy * frame.size.0 + sx) * 3) as usize;
                        [
                            frame.pixels[offset],
                            frame.pixels[offset + 1],
                            frame.pixels[offset + 2],
                        ]
                    } else {
                        [0; 3]
                    };
                let index = palette_index(rgb);
                planes[usize::from(index) * width as usize + x as usize] |= 1 << (y - band);
                used[usize::from(index)] = true;
            }
        }
        let mut first = true;
        for index in 0..256 {
            if !used[index] {
                continue;
            }
            if !first {
                encoded.push(b'$');
            }
            first = false;
            if !defined[index] {
                let [r, g, b] = palette_percent(index as u8);
                write!(encoded, "#{index};2;{r};{g};{b}")?;
                defined[index] = true;
            } else {
                write!(encoded, "#{index}")?;
            }
            let plane = &planes[index * width as usize..(index + 1) * width as usize];
            let end = plane.iter().rposition(|p| *p != 0).map_or(0, |n| n + 1);
            run_length(&mut encoded, &plane[..end]);
        }
        if band + 6 < height {
            encoded.push(b'-');
        }
        if encoded.len() > 32 * 1024 * 1024 {
            return Err("Sixel frame too large; use a smaller window or --renderer text".into());
        }
    }
    encoded.extend_from_slice(b"\x1b\\\x1b[H");
    if synchronized {
        out.write_all(crate::terminal::BEGIN_UPDATE)?;
    }
    out.write_all(&encoded)?;
    if synchronized {
        out.write_all(crate::terminal::END_UPDATE)?;
    }
    Ok(())
}

fn run_length(out: &mut Vec<u8>, plane: &[u8]) {
    let mut offset = 0;
    while offset < plane.len() {
        let value = plane[offset];
        let end = plane[offset..]
            .iter()
            .position(|p| *p != value)
            .map_or(plane.len(), |n| offset + n);
        let count = end - offset;
        if count >= 4 {
            write!(out, "!{count}{}", char::from(value + 63)).expect("writing to Vec cannot fail");
        } else {
            out.extend(std::iter::repeat_n(value + 63, count));
        }
        offset = end;
    }
}

fn palette_index([r, g, b]: [u8; 3]) -> u8 {
    // A 6x6x6 color cube plus 40 gray levels keeps monochrome glyph edges gray.
    let high = r.max(g).max(b);
    let low = r.min(g).min(b);
    if high - low <= 8 {
        let gray = (u32::from(r) + u32::from(g) + u32::from(b)) / 3;
        216 + ((gray * 39 + 127) / 255) as u8
    } else {
        let component = |v| ((u16::from(v) * 5 + 127) / 255) as u8;
        component(r) * 36 + component(g) * 6 + component(b)
    }
}

fn palette_percent(index: u8) -> [u8; 3] {
    if index >= 216 {
        return [((u16::from(index - 216) * 100 + 19) / 39) as u8; 3];
    }
    [index / 36, index / 6 % 6, index % 6].map(|n| n * 20)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monochrome_edges_keep_neutral_colors() {
        for gray in 0..=255 {
            let [r, g, b] = palette_percent(palette_index([gray; 3]));
            assert_eq!(r, g);
            assert_eq!(g, b);
            assert!((i32::from(r) * 255 / 100 - i32::from(gray)).abs() <= 5);
        }
    }
    #[test]
    fn long_flat_bands_are_compressed() {
        let frame = RasterFrame {
            pixels: vec![255; 120 * 6 * 3],
            size: (120, 6),
            display: (120, 6),
        };
        let mut output = Vec::new();
        draw(&mut output, &frame, (120, 6), Some((120, 6)), false).unwrap();
        assert!(output.windows(5).any(|s| s == b"!120~"));
        assert!(output.len() < 100);
        assert!(
            !output
                .windows(crate::terminal::BEGIN_UPDATE.len())
                .any(|s| s == crate::terminal::BEGIN_UPDATE)
        );
    }
}
