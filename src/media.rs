use crate::Result;
use serde_json::Value;
use std::{
    io::{self, BufRead, BufReader, Read},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub struct MediaInfo {
    pub aspect: f64,
    pub duration: f64,
    pub has_audio: bool,
}

impl MediaInfo {
    pub fn probe(path: &Path) -> Result<Self> {
        let output = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_format",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .map_err(|e| format!("ffprobe is required (install FFmpeg): {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "Cannot read video: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        let data: Value = serde_json::from_slice(&output.stdout)?;
        let streams = data["streams"]
            .as_array()
            .ok_or("ffprobe: no streams found")?;
        let video = streams
            .iter()
            .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)
            .ok_or("The file has no video track")?;
        let width = video["width"].as_f64().ok_or("Unknown video width")?;
        let height = video["height"]
            .as_f64()
            .filter(|v| *v > 0.0)
            .ok_or("Unknown video height")?;
        let sar = video["sample_aspect_ratio"]
            .as_str()
            .and_then(|s| s.split_once(':'))
            .and_then(|(a, b)| Some((a.parse::<f64>().ok()?, b.parse::<f64>().ok()?)))
            .filter(|(a, b)| *a > 0.0 && *b > 0.0)
            .map_or(1.0, |(a, b)| a / b);
        let mut aspect = width * sar / height;
        let rotated = video["side_data_list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["rotation"].as_i64())
            .any(|r| r.abs() % 180 == 90);
        if rotated {
            aspect = 1.0 / aspect;
        }
        let duration = media_duration(&data, video)
            .ok_or("Unknown video duration; local files with a known duration are required")?;
        Ok(Self {
            aspect,
            duration,
            has_audio: streams.iter().any(|s| s["codec_type"] == "audio"),
        })
    }
}

fn media_duration(data: &Value, video: &Value) -> Option<f64> {
    let number = |value: &Value| {
        value
            .as_f64()
            .or_else(|| value.as_str()?.parse::<f64>().ok())
    };
    let tick_duration = || {
        let ticks = number(&video["duration_ts"])?;
        let (num, den) = video["time_base"].as_str()?.split_once('/')?;
        Some(ticks * num.parse::<f64>().ok()? / den.parse::<f64>().ok()?)
    };
    [
        number(&data["format"]["duration"]),
        number(&video["duration"]),
        tick_duration(),
    ]
    .into_iter()
    .flatten()
    .find(|value| value.is_finite() && *value > 0.0)
}

/// Always reap child processes, including startup failures and decoder restarts.
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Frame {
    pub time: f64,
    pub pixels: Vec<u8>,
}

pub struct Decoder {
    process: Process,
    frames: Option<Receiver<Frame>>,
    reader: Option<JoinHandle<io::Result<()>>>,
    errors: Option<JoinHandle<String>>,
    ended: bool,
}

impl Decoder {
    pub fn start(path: &Path, start: f64, (cols, rows): (u16, u16), fps: u16) -> Result<Self> {
        let mut process = Process(
            Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-nostdin",
                    "-threads",
                    "2",
                    "-ss",
                ])
                .arg(format!("{start:.6}"))
                .arg("-i")
                .arg(path)
                .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
                // Preserve the last frame of animations shorter than one output
                // interval as well (notably GIFs at a low selected FPS).
                .arg(format!(
                    "fps={fps}:eof_action=pass,scale={cols}:{rows}:flags=area"
                ))
                .args([
                    "-pix_fmt", "rgb24", "-f", "rawvideo", "-threads", "1", "pipe:1",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("ffmpeg is required: {e}"))?,
        );
        let mut stdout = process
            .0
            .stdout
            .take()
            .ok_or("FFmpeg stdout is unavailable")?;
        let stderr = process
            .0
            .stderr
            .take()
            .ok_or("FFmpeg stderr is unavailable")?;
        let (tx, rx) = mpsc::sync_channel(4);
        let length = usize::from(cols) * usize::from(rows) * 3;
        let reader = thread::spawn(move || {
            let mut index = 0_u64;
            loop {
                let mut pixels = vec![0; length];
                match stdout.read_exact(&mut pixels) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                    Err(e) => return Err(e),
                }
                let frame = Frame {
                    time: start + index as f64 / f64::from(fps),
                    pixels,
                };
                if tx.send(frame).is_err() {
                    return Ok(());
                }
                index += 1;
            }
        });
        let errors = thread::spawn(move || {
            let mut text = String::new();
            // Continue draining stderr but keep only a bounded diagnostic tail.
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
        Ok(Self {
            process,
            frames: Some(rx),
            reader: Some(reader),
            errors: Some(errors),
            ended: false,
        })
    }

    pub fn first(&mut self) -> Result<Frame> {
        match self
            .frames
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(15))
        {
            Ok(frame) => Ok(frame),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err("FFmpeg did not produce a first frame within 15 seconds".into())
            }
            Err(_) => {
                self.finish()?;
                Err("FFmpeg produced no video frames".into())
            }
        }
    }

    pub fn try_frame(&mut self) -> Result<Option<Frame>> {
        self.frame_timeout(Duration::ZERO)
    }

    fn frame_timeout(&mut self, timeout: Duration) -> Result<Option<Frame>> {
        if self.ended {
            return Ok(None);
        }
        match self.frames.as_ref().unwrap().recv_timeout(timeout) {
            Ok(frame) => Ok(Some(frame)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.finish()?;
                Ok(None)
            }
        }
    }

    /// Catch up after a slow terminal write without displaying the bounded
    /// queue's oldest frames one render at a time. Give the producer a short
    /// chance to refill a drained queue, but keep controls responsive.
    pub fn advance(
        &mut self,
        frame: &mut Frame,
        next: &mut Option<Frame>,
        target: f64,
        fps: u16,
    ) -> Result<bool> {
        let deadline = Instant::now() + Duration::from_millis(5);
        let half_frame = 0.5 / f64::from(fps);
        let mut changed = false;
        for _ in 0..120 {
            if next.is_none() {
                let wait = if frame.time < target - half_frame {
                    deadline.saturating_duration_since(Instant::now())
                } else {
                    Duration::ZERO
                };
                *next = self.frame_timeout(wait)?;
            }
            match next.as_ref() {
                Some(candidate) if candidate.time <= target + half_frame => {
                    *frame = next.take().unwrap();
                    changed = true;
                }
                _ => break,
            }
        }
        Ok(changed)
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    fn finish(&mut self) -> Result<()> {
        self.ended = true;
        let status = self.process.0.wait()?;
        if let Some(reader) = self.reader.take() {
            reader.join().map_err(|_| "FFmpeg reader panicked")??;
        }
        let errors = self
            .errors
            .take()
            .map(|h| h.join().unwrap_or_default())
            .unwrap_or_default();
        if !status.success() {
            return Err(format!("FFmpeg: {}", errors.trim()).into());
        }
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // Disconnect first: a producer blocked on a full channel can then exit.
        self.frames.take();
        let _ = self.process.0.kill();
        let _ = self.process.0.wait();
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
        if let Some(h) = self.errors.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Player;

    #[test]
    fn duration_falls_back_to_stream_metadata_and_ticks() {
        let data = serde_json::json!({"format": {"duration": "N/A"}});
        let stream = serde_json::json!({"duration": "1.25"});
        assert_eq!(media_duration(&data, &stream), Some(1.25));
        let stream = serde_json::json!({"duration_ts": 125, "time_base": "1/100"});
        assert_eq!(media_duration(&data, &stream), Some(1.25));
        let stream = serde_json::json!({"duration": "NaN", "duration_ts": 1, "time_base": "1/0"});
        assert_eq!(media_duration(&data, &stream), None);
    }

    #[test]
    fn very_short_gif_keeps_a_frame_at_low_output_fps() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let gif = dir.path().join("short.gif");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=white:size=16x16:rate=100",
                "-frames:v",
                "2",
                "-loop",
                "0",
            ])
            .arg(&gif)
            .status()?;
        assert!(status.success());
        let info = MediaInfo::probe(&gif)?;
        assert!(!info.has_audio && info.duration < 0.2);
        let mut decoder = Decoder::start(&gif, 0.0, (8, 8), 5)?;
        assert!(decoder.first()?.pixels.iter().any(|pixel| *pixel > 0));
        Ok(())
    }

    #[test]
    fn decode_and_audio_clock_with_real_media() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let video = dir.path().join("тест video.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=12",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "2",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&video)
            .status()?;
        assert!(status.success());
        let info = MediaInfo::probe(&video)?;
        assert!(info.has_audio);
        assert!((info.aspect - 16.0 / 9.0).abs() < 0.01);
        let mut decoder = Decoder::start(&video, 0.0, (40, 12), 12)?;
        let frame = decoder.first()?;
        assert_eq!(frame.pixels.len(), 40 * 12 * 3);
        assert!(frame.pixels.iter().any(|p| *p > 0));
        // A slow renderer can fall farther behind than the four-frame queue.
        // Each catch-up call has a short responsiveness budget; under load the
        // asynchronous producer may need several iterations to refill it.
        let mut frame = frame;
        let mut next = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        while frame.time < 0.75 - 0.5 / 12.0 {
            assert!(
                Instant::now() < deadline,
                "Decoder did not catch up: {}",
                frame.time
            );
            decoder.advance(&mut frame, &mut next, 0.75, 12)?;
        }
        assert!((frame.time - 0.75).abs() <= 0.5 / 12.0);
        assert!(next.as_ref().is_none_or(|frame| frame.time > 0.75));
        // ao=null validates timing and the audio backend without playing test tones to the user.
        let mut player = Player::start(&video, Some("null"), 40, false)?;
        player.set("pause", false)?;
        thread::sleep(Duration::from_millis(250));
        let before = player.position()?.unwrap();
        assert!(before > 0.0);
        player.set("pause", true)?;
        thread::sleep(Duration::from_millis(100));
        assert!((player.position()?.unwrap() - before).abs() < 0.1);
        player.seek(1.0)?;
        assert!((player.position()?.unwrap() - 1.0).abs() < 0.15);
        player.set("volume", 55)?;
        assert_eq!(player.number("volume")?, Some(55.0));
        player.set("mute", true)?;
        assert!(player.flag("mute")?);
        drop(decoder); // full bounded queue must not deadlock on shutdown
        Ok(())
    }
}
