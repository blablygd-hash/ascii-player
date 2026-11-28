//! Minimal safe owner of the libmpv client API. No playback subprocess or IPC.
use crate::Result;
use libloading::Library;
use serde_json::Value;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::{self, NonNull},
    time::{Duration, Instant},
};

type Create = unsafe extern "C" fn() -> *mut c_void;
type Destroy = unsafe extern "C" fn(*mut c_void);
type Initialize = unsafe extern "C" fn(*mut c_void) -> c_int;
type Set = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type Get = unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int;
type Command = unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int;
type ErrorString = unsafe extern "C" fn(c_int) -> *const c_char;
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}
type Wait = unsafe extern "C" fn(*mut c_void, f64) -> *const Event;

struct Api {
    create: Create,
    destroy: Destroy,
    initialize: Initialize,
    option: Set,
    set: Set,
    get: Get,
    command: Command,
    error: ErrorString,
    wait: Wait,
    _library: Library,
}

impl Api {
    fn load() -> Result<Self> {
        let mut loaded = None;
        for name in ["libmpv.so.2", "libmpv.so", "libmpv.2.dylib", "libmpv.dylib"] {
            // SAFETY: load the system libmpv library; symbols below use the
            // stable C client API signatures from mpv/client.h.
            if let Ok(library) = unsafe { Library::new(name) } {
                loaded = Some(library);
                break;
            }
        }
        let library =
            loaded.ok_or("Нужна libmpv: Arch — пакет mpv; Ubuntu/Debian — libmpv2; macOS — mpv")?;
        // SAFETY: exact C ABI signatures; the Library lives as long as Api,
        // and Player destroys its handle before the library is unloaded.
        unsafe {
            Ok(Self {
                create: *library.get(b"mpv_create\0")?,
                destroy: *library.get(b"mpv_terminate_destroy\0")?,
                initialize: *library.get(b"mpv_initialize\0")?,
                option: *library.get(b"mpv_set_option_string\0")?,
                set: *library.get(b"mpv_set_property_string\0")?,
                get: *library.get(b"mpv_get_property\0")?,
                command: *library.get(b"mpv_command\0")?,
                error: *library.get(b"mpv_error_string\0")?,
                wait: *library.get(b"mpv_wait_event\0")?,
                _library: library,
            })
        }
    }

    fn check(&self, code: c_int, action: &str) -> Result<()> {
        if code < 0 {
            // SAFETY: mpv_error_string returns a static, NUL-terminated string.
            let message = unsafe { CStr::from_ptr((self.error)(code)) }.to_string_lossy();
            return Err(format!("libmpv {action}: {message}").into());
        }
        Ok(())
    }
}

pub struct Player {
    handle: NonNull<c_void>,
    api: Api,
}

impl Player {
    pub fn start(
        path: &Path,
        audio_output: Option<&str>,
        volume: u16,
        muted: bool,
    ) -> Result<Self> {
        let api = Api::load()?;
        // SAFETY: mpv_create takes no arguments; null is handled below.
        let handle = NonNull::new(unsafe { (api.create)() }).ok_or("Не удалось создать libmpv")?;
        let mut player = Self { handle, api };
        for (name, value) in [
            ("config", "no"),
            ("terminal", "no"),
            ("input-terminal", "no"),
            ("vo", "null"),
            ("idle", "yes"),
            ("keep-open", "yes"),
            ("pause", "yes"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("vd-lavc-threads", "1"),
            ("audio-display", "no"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
        ] {
            player.option(name, value)?;
        }
        player.option("volume", &volume.to_string())?;
        player.option("mute", if muted { "yes" } else { "no" })?;
        if let Some(ao) = audio_output {
            player.option("ao", ao)?;
        }
        // SAFETY: handle is valid, owned and has not been initialized before.
        player.api.check(
            unsafe { (player.api.initialize)(player.handle.as_ptr()) },
            "initialize",
        )?;
        let path = CString::new(path.as_os_str().as_bytes())?;
        player.command(&[CString::new("loadfile")?, path, CString::new("replace")?])?;
        player.wait_restart(Duration::from_secs(10))?;
        Ok(player)
    }

    fn option(&mut self, name: &str, value: &str) -> Result<()> {
        let (key, value) = (CString::new(name)?, CString::new(value)?);
        // SAFETY: handle and C strings remain valid throughout this call.
        self.api.check(
            unsafe { (self.api.option)(self.handle.as_ptr(), key.as_ptr(), value.as_ptr()) },
            name,
        )
    }

    fn command(&mut self, args: &[CString]) -> Result<()> {
        let mut pointers: Vec<_> = args.iter().map(|s| s.as_ptr()).collect();
        pointers.push(ptr::null());
        // SAFETY: a NULL-terminated array of valid C strings, live for this call.
        self.api.check(
            unsafe { (self.api.command)(self.handle.as_ptr(), pointers.as_ptr()) },
            "command",
        )
    }

    pub fn set(&mut self, name: &str, value: impl Into<Value>) -> Result<()> {
        let value = match value.into() {
            Value::Bool(true) => "yes".into(),
            Value::Bool(false) => "no".into(),
            Value::String(s) => s,
            v => v.to_string(),
        };
        let (key, value) = (CString::new(name)?, CString::new(value)?);
        // SAFETY: valid owned handle and NUL-terminated strings.
        self.api.check(
            unsafe { (self.api.set)(self.handle.as_ptr(), key.as_ptr(), value.as_ptr()) },
            name,
        )
    }

    pub fn number(&mut self, name: &str) -> Result<Option<f64>> {
        let key = CString::new(name)?;
        let mut value = 0.0_f64;
        // SAFETY: MPV_FORMAT_DOUBLE=5 writes exactly one f64 into value.
        let code = unsafe {
            (self.api.get)(
                self.handle.as_ptr(),
                key.as_ptr(),
                5,
                (&mut value as *mut f64).cast(),
            )
        };
        if code == -10 {
            return Ok(None);
        } // MPV_ERROR_PROPERTY_UNAVAILABLE
        self.api.check(code, name)?;
        Ok(Some(value))
    }

    pub fn flag(&mut self, name: &str) -> Result<bool> {
        let key = CString::new(name)?;
        let mut value: c_int = 0;
        // SAFETY: MPV_FORMAT_FLAG=3 writes exactly one C int into value.
        let code = unsafe {
            (self.api.get)(
                self.handle.as_ptr(),
                key.as_ptr(),
                3,
                (&mut value as *mut c_int).cast(),
            )
        };
        if code == -10 {
            return Ok(false);
        }
        self.api.check(code, name)?;
        Ok(value != 0)
    }

    pub fn position(&mut self) -> Result<Option<f64>> {
        self.number("playback-time")
    }
    pub fn eof(&mut self) -> Result<bool> {
        self.flag("eof-reached")
    }

    pub fn seek(&mut self, target: f64) -> Result<()> {
        while self.event(0.0)? != 0 {} // Drain old PLAYBACK_RESTART events.
        self.command(&[
            CString::new("seek")?,
            CString::new(target.to_string())?,
            CString::new("absolute+exact")?,
        ])?;
        // The command schedules a seek; the seeking property may still be false
        // immediately afterwards. PLAYBACK_RESTART confirms the new frame.
        self.wait_restart(Duration::from_secs(5))
    }

    fn event(&mut self, timeout: f64) -> Result<c_int> {
        // SAFETY: valid handle, nonnegative timeout; mpv's returned event lives
        // until the next wait call. Copy the id before returning.
        let event = unsafe { (self.api.wait)(self.handle.as_ptr(), timeout) };
        if event.is_null() {
            return Err("libmpv: null event".into());
        }
        Ok(unsafe { (*event).id })
    }

    fn wait_restart(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self.event(0.05)? {
                21 => return Ok(()), // MPV_EVENT_PLAYBACK_RESTART
                1 | 7 => {
                    return Err(
                        "libmpv не смог воспроизвести файл; проверь кодек и аудиоустройство".into(),
                    );
                }
                _ => {}
            }
            if crate::terminal::interrupted() {
                return Err("Воспроизведение прервано".into());
            }
        }
        Err("libmpv: ожидание готовности видео заняло слишком много времени".into())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: exclusively owned live handle, destroyed exactly once while
        // the shared library is still loaded. mpv joins its internal threads.
        unsafe {
            (self.api.destroy)(self.handle.as_ptr());
        }
    }
}
