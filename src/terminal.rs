use crate::Result;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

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

    pub fn keys(&mut self) -> Result<Vec<Key>> {
        // Reading with VMIN=0 / VTIME=0 never blocks. Parse escape sequences
        // across reads so arrows still work over slow terminal connections.
        let mut bytes = [0_u8; 128];
        let n = io::stdin().read(&mut bytes)?;
        self.pending.extend_from_slice(&bytes[..n]);
        Ok(parse_keys(&mut self.pending))
    }

    pub fn mark_graphics(&mut self) {
        self.graphics = true;
    }
}

fn parse_keys(bytes: &mut Vec<u8>) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            3 | 4 | b'q' => keys.push(Key::Quit),
            5 => keys.push(Key::Export),
            24 => keys.push(Key::CancelExport),
            27 => {
                if i + 1 == bytes.len() {
                    break;
                }
                if matches!(bytes[i + 1], b'[' | b'O') {
                    let Some(end) =
                        (i + 2..bytes.len()).find(|&j| (0x40..=0x7e).contains(&bytes[j]))
                    else {
                        break;
                    };
                    match bytes[end] {
                        b'D' => keys.push(Key::Left),
                        b'C' => keys.push(Key::Right),
                        b'A' => keys.push(Key::Up),
                        b'B' => keys.push(Key::Down),
                        _ => {}
                    }
                    i = end;
                } else {
                    i += 1;
                }
            }
            b if b.is_ascii() && !b.is_ascii_control() => keys.push(Key::Char(char::from(b))),
            _ => {}
        }
        i += 1;
    }
    bytes.drain(..i);
    keys
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // Recover even if an I/O error interrupted a synchronized redraw.
        let _ = io::stdout().write_all(END_UPDATE);
        if self.graphics {
            let _ = crate::graphics::clear(&mut io::stdout());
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
