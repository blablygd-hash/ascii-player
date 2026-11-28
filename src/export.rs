//! Offline MP4 conversion, using the existing decoder and glyph rasterizer.
//! The player only starts/polls/cancels a worker; its audio clock is unchanged.
use crate::{Result, graphics::Graphics, media::Decoder, render::Settings};
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    os::fd::AsRawFd,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct Request {
    pub source: PathBuf,
    pub directory: PathBuf,
    pub settings: Settings,
    pub dims: (u16, u16),
    pub terminal_size: (u16, u16),
    pub screen_pixels: Option<(u32, u32)>,
    pub font: Option<PathBuf>,
    pub duration: f64,
    pub has_audio: bool,
}

pub enum Outcome {
    Saved(PathBuf),
    Cancelled,
    Failed(String),
}

pub struct Job {
    cancel: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    total: f64,
    result: Receiver<Outcome>,
    worker: Option<JoinHandle<()>>,
}

impl Job {
    pub fn start(request: Request) -> Result<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let frames = Arc::new(AtomicU64::new(0));
        let total = (request.duration * f64::from(request.settings.fps))
            .ceil()
            .max(1.0);
        let (tx, result) = mpsc::channel();
        let stop = Arc::clone(&cancel);
        let progress = Arc::clone(&frames);
        let worker = thread::Builder::new()
            .name("ascii-mp4-export".into())
            .spawn(move || {
                let result = convert(&request, &stop, &progress);
                let outcome = match result {
                    Ok(path) => Outcome::Saved(path),
                    Err(_) if stop.load(Ordering::Relaxed) => Outcome::Cancelled,
                    Err(error) => Outcome::Failed(error.to_string()),
                };
                let _ = tx.send(outcome);
            })?;
        Ok(Self {
            cancel,
            frames,
            total,
            result,
            worker: Some(worker),
        })
    }

    pub fn percent(&self) -> u8 {
        ((self.frames.load(Ordering::Relaxed) as f64 / self.total * 100.0) as u8).min(99)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn cancel_and_wait(&mut self) -> Outcome {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.poll()
            .unwrap_or_else(|| Outcome::Failed("Export worker stopped unexpectedly".into()))
    }

    pub fn poll(&mut self) -> Option<Outcome> {
        let outcome = match self.result.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                Outcome::Failed("Export worker stopped unexpectedly".into())
            }
        };
        if self
            .worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            return Some(Outcome::Failed("Export worker panicked".into()));
        }
        Some(outcome)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err("Export cancelled".into())
    } else {
        Ok(())
    }
}

fn convert(request: &Request, cancel: &AtomicBool, frames: &AtomicU64) -> Result<PathBuf> {
    check_cancel(cancel)?;
    fs::create_dir_all(&request.directory)?;
    let directory = request.directory.canonicalize()?;
    let temporary = tempfile::Builder::new()
        .prefix(".ascii-export-")
        .suffix(".mp4")
        .tempfile_in(&directory)?;
    let mut renderer = Graphics::new(request.font.as_deref())?;
    let mut decoder = Decoder::start(&request.source, 0.0, request.dims, request.settings.fps)?;
    let mut encoder = None;
    loop {
        check_cancel(cancel)?;
        let Some(frame) = decoder.try_frame()? else {
            if decoder.ended() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
            continue;
        };
        let raster = renderer.rasterize(
            &frame.pixels,
            request.dims,
            request.terminal_size,
            request.screen_pixels,
            &request.settings,
        );
        if encoder.is_none() {
            encoder = Some(Encoder::start(request, raster.size, temporary.path())?);
        }
        let encoder = encoder.as_mut().unwrap();
        if let Err(error) = encoder.write_frame(&raster.pixels, cancel) {
            return Err(encoder.abort_error(error).into());
        }
        frames.fetch_add(1, Ordering::Relaxed);
    }
    let mut encoder = encoder.ok_or("No frames to export")?;
    encoder.finish(cancel)?;
    check_cancel(cancel)?;
    // Publish only a complete MP4. Persist without clobbering even if another
    // export/process chose the same final filename while we were encoding.
    let stem = request
        .source
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let mut temporary = temporary;
    for index in 1..=100_000 {
        check_cancel(cancel)?;
        let suffix = if index == 1 {
            String::new()
        } else {
            format!("-{index}")
        };
        let output = directory.join(format!("{stem}.ascii{suffix}.mp4"));
        match temporary.persist_noclobber(&output) {
            Ok(_) => return Ok(output),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temporary = error.file;
            }
            Err(error) => return Err(error.error.into()),
        }
    }
    Err("Could not find an unused MP4 filename".into())
}

struct Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    errors: Option<JoinHandle<String>>,
}

impl Encoder {
    fn start(
        request: &Request,
        (width, height): (u32, u32),
        output: &std::path::Path,
    ) -> Result<Self> {
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-y",
                "-f",
                "rawvideo",
                "-pixel_format",
                "rgb24",
                "-video_size",
            ])
            .arg(format!("{width}x{height}"))
            .arg("-framerate")
            .arg(request.settings.fps.to_string())
            .args(["-i", "pipe:0", "-threads", "1", "-i"])
            .arg(&request.source)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0?",
                "-vf",
                "pad=ceil(iw/2)*2:ceil(ih/2)*2",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "18",
                "-pix_fmt",
                "yuv420p",
                "-threads",
                "2",
            ]);
        if request.has_audio {
            // Pad short audio; end on the video stream, not on an early audio EOF.
            command.args(["-c:a", "aac", "-b:a", "192k", "-af", "apad", "-shortest"]);
        }
        command.arg("-t").arg(format!("{:.9}", request.duration));
        command
            .args(["-movflags", "+faststart", "-f", "mp4"])
            .arg(output);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take();
        let stderr = child.stderr.take().ok_or("FFmpeg stderr is unavailable")?;
        let errors = thread::spawn(move || {
            let mut text = String::new();
            for line in BufReader::new(stderr)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if text.len() > 8192 {
                    text.clear();
                }
                text.push_str(&line);
                text.push('\n');
            }
            text
        });
        let encoder = Self {
            child,
            stdin,
            errors: Some(errors),
        };
        let fd = encoder
            .stdin
            .as_ref()
            .ok_or("FFmpeg stdin is unavailable")?
            .as_raw_fd();
        // SAFETY: fd is a live owned pipe descriptor. Nonblocking writes plus
        // short poll intervals make cancellation work under encoder backpressure.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(encoder)
    }

    fn write_frame(&mut self, bytes: &[u8], cancel: &AtomicBool) -> Result<()> {
        let stdin = self.stdin.as_mut().ok_or("FFmpeg stdin closed")?;
        let mut offset = 0;
        while offset < bytes.len() {
            check_cancel(cancel)?;
            let mut fd = libc::pollfd {
                fd: stdin.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: one valid pollfd; no pointers retained by poll.
            let ready = unsafe { libc::poll(&mut fd, 1, 50) };
            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error.into());
            }
            if ready == 0 {
                continue;
            }
            let end = (offset + 4096).min(bytes.len());
            match stdin.write(&bytes[offset..end]) {
                Ok(0) => return Err("FFmpeg stopped reading frames".into()),
                Ok(count) => offset += count,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn finish(&mut self, cancel: &AtomicBool) -> Result<()> {
        self.stdin.take();
        loop {
            check_cancel(cancel)?;
            if let Some(status) = self.child.try_wait()? {
                let errors = self.take_errors();
                if !status.success() {
                    return Err(format!("FFmpeg MP4: {}", errors.trim()).into());
                }
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn take_errors(&mut self) -> String {
        self.errors
            .take()
            .map(|h| h.join().unwrap_or_default())
            .unwrap_or_default()
    }

    fn abort_error(&mut self, error: impl std::fmt::Display) -> String {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let details = self.take_errors();
        format!("FFmpeg MP4: {error} {}", details.trim())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.take_errors();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ColorMode, media::MediaInfo};
    use serde_json::Value;
    use std::time::Instant;

    fn fixture(audio: bool) -> Result<(tempfile::TempDir, Request)> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("тест with spaces.mp4");
        let mut command = Command::new("ffmpeg");
        command.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=white:size=160x90:rate=12",
        ]);
        if audio {
            command.args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-c:a",
                "aac",
            ]);
        }
        assert!(
            command
                .args(["-t", "0.75", "-c:v", "mpeg4"])
                .arg(&source)
                .status()?
                .success()
        );
        let info = MediaInfo::probe(&source)?;
        let request = Request {
            source,
            directory: directory.path().join("exports"),
            dims: (41, 11),
            terminal_size: (80, 24),
            screen_pixels: Some((641, 385)),
            font: None,
            duration: info.duration,
            has_audio: info.has_audio,
            settings: Settings {
                width: None,
                fps: 12,
                color: ColorMode::Mono,
                brightness: 0.0,
                contrast: 1.0,
                volume: 0,
                muted: true,
                invert: false,
                ramp: 0,
                custom_ramp: Some("@@".into()),
                cell_aspect: 0.5,
                quality: 1.0,
            },
        };
        Ok((directory, request))
    }

    fn wait(job: &mut Job) -> Result<PathBuf> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match job.poll() {
                Some(Outcome::Saved(path)) => return Ok(path),
                Some(Outcome::Failed(error)) => return Err(error.into()),
                Some(Outcome::Cancelled) => return Err("Unexpected cancellation".into()),
                None => {}
            }
            assert!(Instant::now() < deadline, "MP4 conversion stalled");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn real_mp4_has_ascii_picture_original_audio_and_no_overwrites() -> Result<()> {
        let (_directory, request) = fixture(true)?;
        let original = fs::read(&request.source)?;
        fs::create_dir_all(&request.directory)?;
        let existing = request.directory.join("тест with spaces.ascii.mp4");
        fs::write(&existing, b"existing user file")?;
        let directory = request.directory.clone();
        let source = request.source.clone();
        let mut job = Job::start(request)?;
        let output = wait(&mut job)?;
        assert!(output.ends_with("тест with spaces.ascii-2.mp4"));
        assert_eq!(fs::read(&existing)?, b"existing user file");
        assert_eq!(fs::read(source)?, original);
        let metadata = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_format",
                "-of",
                "json",
            ])
            .arg(&output)
            .output()?;
        assert!(metadata.status.success());
        let metadata: Value = serde_json::from_slice(&metadata.stdout)?;
        let streams = metadata["streams"].as_array().unwrap();
        let video = streams.iter().find(|s| s["codec_type"] == "video").unwrap();
        assert_eq!(video["codec_name"], "h264");
        assert_eq!(video["width"], 330); // Odd glyph raster padded for yuv420p.
        assert_eq!(video["height"], 176);
        assert!(streams.iter().any(|s| s["codec_name"] == "aac"));
        let duration = metadata["format"]["duration"]
            .as_str()
            .unwrap()
            .parse::<f64>()?;
        assert!(
            (duration - 0.75).abs() < 0.15,
            "Unexpected MP4 duration {duration}: {metadata}"
        );
        let image = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&output)
            .args([
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .output()?;
        assert!(image.status.success());
        assert!(image.stdout.iter().any(|p| *p < 10)); // Black holes around glyphs.
        assert!(image.stdout.iter().any(|p| *p > 200)); // White glyph strokes.
        let audio = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&output)
            .args(["-vn", "-f", "s16le", "pipe:1"])
            .output()?;
        assert!(audio.status.success());
        assert!(
            audio
                .stdout
                .as_chunks::<2>()
                .0
                .iter()
                .any(|p| i16::from_le_bytes([p[0], p[1]]).unsigned_abs() > 1000)
        );
        assert_eq!(fs::read_dir(directory)?.count(), 2); // Existing file + complete MP4, no temporary.
        Ok(())
    }

    #[test]
    fn silent_video_exports_without_an_audio_track() -> Result<()> {
        let (_directory, request) = fixture(false)?;
        let mut job = Job::start(request)?;
        let output = wait(&mut job)?;
        let info = MediaInfo::probe(&output)?;
        assert!(!info.has_audio);
        assert!((info.duration - 0.75).abs() < 0.15);
        Ok(())
    }

    #[test]
    fn encoder_backpressure_does_not_block_cancellation() -> Result<()> {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().unwrap();
        let fd = stdin.as_raw_fd();
        // SAFETY: a live pipe descriptor owned by stdin.
        assert!(unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } >= 0);
        let mut encoder = Encoder {
            child,
            stdin: Some(stdin),
            errors: None,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        assert!(encoder.write_frame(&vec![0; 1024 * 1024], &cancel).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        trigger.join().unwrap();
        Ok(())
    }
}
