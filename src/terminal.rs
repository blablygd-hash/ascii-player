use crate::Result;
use crate::capabilities::{self, Capabilities, Response};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
pub const BEGIN_UPDATE: &[u8] = b"\x1b[?2026h";
pub const END_UPDATE: &[u8] = b"\x1b[?2026l";

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

pub fn set_title(out: &mut impl Write, title: &str) -> io::Result<()> {
    let title: String = title
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    write!(out, "\x1b]2;{title}\x1b\\")
}

pub struct Terminal {
    original: libc::termios,
    pending: Vec<u8>,
    signals: Vec<signal_hook_registry::SigId>,
    graphics: bool,
    sixel: bool,
    sixel_original: Option<bool>,
    capabilities: Capabilities,
    queued_keys: Vec<Key>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Char(char),
    Left,
    Right,
    Up,
    Down,
    Export,
    CancelExport,
    Quit,
}

pub fn size() -> (u16, u16) {
    let mut ws = std::mem::MaybeUninit::<libc::winsize>::zeroed();
    // SAFETY: ioctl writes one winsize into valid, aligned storage.
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, ws.as_mut_ptr()) } == 0 {
        // SAFETY: successful TIOCGWINSZ initialized the structure.
        let ws = unsafe { ws.assume_init() };
        if ws.ws_col > 0 && ws.ws_row > 0 {
            return (ws.ws_col, ws.ws_row);
        }
    }
    (80, 24)
}

pub fn pixel_size() -> Option<(u32, u32)> {
    let mut ws = std::mem::MaybeUninit::<libc::winsize>::zeroed();
    // SAFETY: valid initialized storage for one winsize.
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, ws.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: successful ioctl initialized winsize.
    let ws = unsafe { ws.assume_init() };
    (ws.ws_xpixel > 0 && ws.ws_ypixel > 0)
        .then_some((u32::from(ws.ws_xpixel), u32::from(ws.ws_ypixel)))
}

impl Terminal {
    pub fn enter() -> Result<Self> {
        let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr initializes the pointed-to termios on success.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: checked tcgetattr's return value above.
        let original = unsafe { original.assume_init() };
        let mut raw = original;
        // SAFETY: raw is an initialized termios; stdin is a terminal.
        unsafe {
            libc::cfmakeraw(&mut raw);
        }
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 0;
        // SAFETY: passes a valid termios to tcsetattr.
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut guard = Self {
            original,
            pending: Vec::new(),
            signals: Vec::new(),
            graphics: false,
            sixel: false,
            sixel_original: None,
            capabilities: Capabilities::default(),
            queued_keys: Vec::new(),
        };
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: the handler only stores into a lock-free atomic flag;
            // cleanup and terminal I/O happen later on the main thread.
            let id = unsafe {
                signal_hook_registry::register(signal, || {
                    INTERRUPTED.store(true, Ordering::Relaxed);
                })
            }?;
            guard.signals.push(id);
        }
        write!(
            io::stdout(),
            "\x1b[22;0t\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[0m\x1b[40m\x1b[2J\x1b[H"
        )?;
        io::stdout().flush()?;
        Ok(guard)
    }

    fn input(&mut self) -> Result<Vec<Input>> {
        // Reading with VMIN=0 / VTIME=0 never blocks. Parse escape sequences
        // across reads so arrows still work over slow terminal connections.
        let mut bytes = [0_u8; 1024];
        let n = io::stdin().read(&mut bytes)?;
        self.pending.extend_from_slice(&bytes[..n]);
        Ok(parse_input(&mut self.pending))
    }

    pub fn probe(&mut self, timeout: Duration) -> Result<Capabilities> {
        let previous = self.capabilities;
        self.capabilities = Capabilities {
            initial_cells: size(),
            ..Capabilities::default()
        };
        if !capabilities::multiplexer() {
            write!(
                io::stdout(),
                "\x1b_Ga=q,i={},s=1,v=1,f=24;AAAA\x1b\\",
                capabilities::QUERY_ID
            )?;
        }
        write!(io::stdout(), "\x1b[14t\x1b[16t\x1b[?2026$p\x1b[?80$p\x1b[c")?;
        io::stdout().flush()?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline && !interrupted() {
            let mut fd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(20) as i32;
            // SAFETY: poll receives one initialized descriptor structure.
            let ready = unsafe { libc::poll(&mut fd, 1, wait.max(1)) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error.into());
            }
            if ready > 0 {
                for event in self.input()? {
                    match event {
                        Input::Key(key) => self.queued_keys.push(key),
                        Input::Response(response) => self.capabilities.observe(response),
                    }
                }
                if self.capabilities.attributes_received {
                    break;
                }
            }
        }
        // Some terminals report geometry only once. Retain a usable cell size
        // when a resize probe receives no new pixel dimensions.
        if self.capabilities.pixels.is_none() && self.capabilities.cell_pixels.is_none() {
            self.capabilities.cell_pixels = previous.cell_pixels;
            self.capabilities.pixels = previous.screen_pixels(size(), None);
        }
        Ok(self.capabilities)
    }

    pub fn keys(&mut self) -> Result<Vec<Key>> {
        let mut keys = std::mem::take(&mut self.queued_keys);
        for event in self.input()? {
            match event {
                Input::Key(key) => keys.push(key),
                Input::Response(response) => self.capabilities.observe(response),
            }
        }
        Ok(keys)
    }

    pub fn mark_graphics(&mut self) {
        self.graphics = true;
    }
    pub fn mark_sixel(&mut self) {
        if !self.sixel {
            self.sixel_original = self.capabilities.sixel_fixed;
        }
        self.sixel = true;
    }
}

#[derive(Debug, PartialEq)]
enum Input {
    Key(Key),
    Response(Response),
}

fn parse_input(bytes: &mut Vec<u8>) -> Vec<Input> {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            3 | 4 | b'q' => keys.push(Input::Key(Key::Quit)),
            5 => keys.push(Input::Key(Key::Export)),
            24 => keys.push(Input::Key(Key::CancelExport)),
            27 => {
                if i + 1 == bytes.len() {
                    break;
                }
                if matches!(bytes[i + 1], b'_' | b'P' | b']' | b'^') {
                    let start = i + 2;
                    let ending = (start..bytes.len()).find_map(|j| {
                        if bytes[j] == 7 || bytes[j] == 0x9c {
                            Some((j, 1))
                        } else if bytes[j] == 27 && bytes.get(j + 1) == Some(&b'\\') {
                            Some((j, 2))
                        } else {
                            None
                        }
                    });
                    let Some((end, length)) = ending else {
                        if let Some(offset) = bytes[start..].iter().position(|b| *b == 3) {
                            keys.push(Input::Key(Key::Quit));
                            i = start + offset + 1;
                            continue;
                        }
                        if bytes.len() - start > 16384 {
                            i = bytes.len();
                        }
                        break;
                    };
                    if bytes[i + 1] == b'_'
                        && let Some(response) = capabilities::string_response(&bytes[start..end])
                    {
                        keys.push(Input::Response(response));
                    }
                    i = end + length;
                    continue;
                } else if matches!(bytes[i + 1], b'[' | b'O') {
                    let Some(end) =
                        (i + 2..bytes.len()).find(|&j| (0x40..=0x7e).contains(&bytes[j]))
                    else {
                        break;
                    };
                    if bytes[i + 1] == b'['
                        && let Some(response) =
                            capabilities::csi_response(&bytes[i + 2..end], bytes[end])
                    {
                        keys.push(Input::Response(response));
                    }
                    let key = match bytes[end] {
                        b'D' => Some(Key::Left),
                        b'C' => Some(Key::Right),
                        b'A' => Some(Key::Up),
                        b'B' => Some(Key::Down),
                        _ => None,
                    };
                    if let Some(key) = key {
                        keys.push(Input::Key(key));
                    }
                    i = end;
                } else {
                    i += 1;
                }
            }
            b if b.is_ascii() && !b.is_ascii_control() => {
                keys.push(Input::Key(Key::Char(char::from(b))))
            }
            _ => {}
        }
        i += 1;
    }
    bytes.drain(..i);
    keys
}

#[cfg(test)]
fn parse_keys(bytes: &mut Vec<u8>) -> Vec<Key> {
    parse_input(bytes)
        .into_iter()
        .filter_map(|input| match input {
            Input::Key(key) => Some(key),
            _ => None,
        })
        .collect()
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // Recover even if an I/O error interrupted a synchronized redraw.
        let _ = io::stdout().write_all(END_UPDATE);
        if self.graphics {
            let _ = crate::graphics::clear(&mut io::stdout());
        }
        if self.sixel {
            let restore = if self.sixel_original == Some(true) {
                "\x1b[?80h"
            } else {
                "\x1b[?80l"
            };
            let _ = io::stdout().write_all(restore.as_bytes());
        }
        let _ = write!(
            io::stdout(),
            "\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l\x1b[23;0t"
        );
        let _ = io::stdout().flush();
        // SAFETY: original was initialized by tcgetattr and is still valid.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original);
        }
        for id in self.signals.drain(..) {
            signal_hook_registry::unregister(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_terminal_replies_never_become_hotkeys() {
        let response = format!(
            "\x1b_Gi={};OK\x1b\\\x1b[?62;4;22c\x1b[4;640;960t\x1b[?2026;2$y\x1bP1$rquit\x1b\\\x1b]2;quit\x07",
            capabilities::QUERY_ID
        );
        let mut pending = Vec::new();
        let mut events = Vec::new();
        for byte in response.bytes() {
            pending.push(byte);
            events.extend(parse_input(&mut pending));
        }
        assert_eq!(
            events,
            vec![
                Input::Response(Response::Kitty(true)),
                Input::Response(Response::Attributes(true)),
                Input::Response(Response::WindowPixels(960, 640)),
                Input::Response(Response::Mode(2026, 2)),
            ]
        );
        assert!(pending.is_empty());
        pending.extend_from_slice(b"l\x1b[Aq");
        assert_eq!(
            parse_keys(&mut pending),
            vec![Key::Char('l'), Key::Up, Key::Quit]
        );
    }
    #[test]
    fn fragmented_arrows_do_not_leak_into_shortcuts() {
        let mut bytes = b"\x1b[".to_vec();
        assert!(parse_keys(&mut bytes).is_empty());
        bytes.extend_from_slice(b"C?\x03");
        assert_eq!(
            parse_keys(&mut bytes),
            vec![Key::Right, Key::Char('?'), Key::Quit]
        );
        assert!(bytes.is_empty());
    }

    #[test]
    fn quality_arrows_in_normal_and_application_mode() {
        let mut bytes = b"\x1b[A\x1b[B\x1bOA\x1bOB".to_vec();
        assert_eq!(
            parse_keys(&mut bytes),
            vec![Key::Up, Key::Down, Key::Up, Key::Down]
        );
    }

    #[test]
    fn export_control_keys_are_not_dropped() {
        let mut bytes = vec![5, 24];
        assert_eq!(parse_keys(&mut bytes), vec![Key::Export, Key::CancelExport]);
    }
}
