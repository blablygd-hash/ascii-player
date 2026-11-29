//! Terminal replies are preferred over emulator names for graphics selection.
use crate::ColorMode;

pub const QUERY_ID: u32 = 0x41534300;

#[derive(Clone, Copy, Debug, Default)]
pub struct Capabilities {
    pub kitty: bool,
    pub sixel: bool,
    pub synchronized: bool,
    pub sixel_fixed: Option<bool>,
    pub pixels: Option<(u32, u32)>,
    pub cell_pixels: Option<(u32, u32)>,
    pub initial_cells: (u16, u16),
    pub attributes_received: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Response {
    Kitty(bool),
    Attributes(bool),
    WindowPixels(u32, u32),
    CellPixels(u32, u32),
    Mode(u16, u16),
}

impl Capabilities {
    pub fn observe(&mut self, response: Response) {
        match response {
            Response::Kitty(supported) => self.kitty = supported,
            Response::Attributes(sixel) => {
                self.sixel = sixel;
                self.attributes_received = true;
            }
            Response::WindowPixels(w, h) => self.pixels = Some((w, h)),
            Response::CellPixels(w, h) => self.cell_pixels = Some((w, h)),
            Response::Mode(2026, state) => self.synchronized = matches!(state, 1 | 2),
            Response::Mode(80, state) => {
                self.sixel_fixed = match state {
                    1 | 3 => Some(true),
                    2 | 4 => Some(false),
                    _ => None,
                }
            }
            _ => {}
        }
    }

    pub fn screen_pixels(
        &self,
        cells: (u16, u16),
        ioctl: Option<(u32, u32)>,
    ) -> Option<(u32, u32)> {
        if ioctl.is_some() {
            return ioctl;
        }
        if let Some((w, h)) = self.cell_pixels {
            return Some((w * u32::from(cells.0), h * u32::from(cells.1)));
        }
        let (w, h) = self.pixels?;
        let (cols, rows) = self.initial_cells;
        if cols == 0 || rows == 0 {
            return None;
        }
        Some((
            w * u32::from(cells.0) / u32::from(cols),
            h * u32::from(cells.1) / u32::from(rows),
        ))
    }
}

pub fn multiplexer() -> bool {
    ["TMUX", "STY"]
        .iter()
        .any(|key| std::env::var(key).is_ok_and(|value| !value.is_empty()))
}

pub fn automatic_color() -> ColorMode {
    color_for(
        &std::env::var("TERM").unwrap_or_default(),
        &std::env::var("COLORTERM").unwrap_or_default(),
        &std::env::var("TERM_PROGRAM").unwrap_or_default(),
    )
}

fn color_for(term: &str, colorterm: &str, program: &str) -> ColorMode {
    let colorterm = colorterm.to_ascii_lowercase();
    let program = program.to_ascii_lowercase();
    if matches!(colorterm.as_str(), "truecolor" | "24bit")
        || term.contains("direct")
        || term.contains("kitty")
        || matches!(program.as_str(), "ghostty" | "wezterm" | "iterm.app")
    {
        ColorMode::Truecolor
    } else if term.contains("256color") {
        ColorMode::Ansi
    } else {
        ColorMode::Mono
    }
}

pub fn csi_response(body: &[u8], end: u8) -> Option<Response> {
    let text = std::str::from_utf8(body).ok()?;
    if end == b'c' {
        let params = numbers(text.strip_prefix('?')?)?;
        return Some(Response::Attributes(params.iter().skip(1).any(|n| *n == 4)));
    }
    if end == b'y' {
        let params = numbers(text.strip_prefix('?')?.strip_suffix('$')?)?;
        if params.len() == 2 {
            return Some(Response::Mode(
                params[0].try_into().ok()?,
                params[1].try_into().ok()?,
            ));
        }
    }
    if end == b't' {
        let params = numbers(text)?;
        if params.len() == 3
            && params[1] > 0
            && params[2] > 0
            && params[1] <= 32768
            && params[2] <= 32768
        {
            return match params[0] {
                4 => Some(Response::WindowPixels(params[2], params[1])),
                6 => Some(Response::CellPixels(params[2], params[1])),
                _ => None,
            };
        }
    }
    None
}

fn numbers(text: &str) -> Option<Vec<u32>> {
    text.split(';').map(|n| n.parse().ok()).collect()
}

pub fn string_response(body: &[u8]) -> Option<Response> {
    let text = std::str::from_utf8(body).ok()?.strip_prefix('G')?;
    let (fields, result) = text.split_once(';')?;
    let ours = fields.split(',').any(|field| {
        field.strip_prefix("i=").and_then(|n| n.parse::<u32>().ok()) == Some(QUERY_ID)
    });
    ours.then_some(Response::Kitty(result == "OK"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_cover_graphics_geometry_and_sync() {
        let mut caps = Capabilities {
            initial_cells: (80, 24),
            ..Capabilities::default()
        };
        for (body, end) in [
            (b"?62;4;22".as_slice(), b'c'),
            (b"4;480;800", b't'),
            (b"?2026;2$", b'y'),
        ] {
            caps.observe(csi_response(body, end).unwrap());
        }
        assert!(caps.sixel && caps.synchronized);
        assert_eq!(caps.screen_pixels((160, 48), None), Some((1600, 960)));
        caps.observe(csi_response(b"6;20;10", b't').unwrap());
        assert_eq!(caps.screen_pixels((90, 30), None), Some((900, 600)));
        assert_eq!(
            caps.screen_pixels((90, 30), Some((901, 601))),
            Some((901, 601))
        );
    }
    #[test]
    fn color_selection_respects_basic_terminals() {
        assert_eq!(
            color_for("xterm-256color", "truecolor", ""),
            ColorMode::Truecolor
        );
        assert_eq!(color_for("xterm-256color", "", ""), ColorMode::Ansi);
        assert_eq!(color_for("vt100", "", ""), ColorMode::Mono);
        assert_eq!(color_for("linux", "", ""), ColorMode::Mono);
    }
}
