//! Resolve URLs to temporary local media, then reuse the ordinary player.
use crate::{
    Result,
    network::{self, DnsMode, Relay},
    render,
    terminal::{self, Key, Terminal},
};
use std::{
    io::{self, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;

const PROGRESS: &str = "ASCII_PROGRESS:";
const FILE: &str = "ASCII_FILE:";
const POSTPROCESS: &str = "ASCII_POSTPROCESS:";

pub struct Source {
    pub path: PathBuf,
    pub export_directory: PathBuf,
    // Keep the source alive until decoders, audio and exports have stopped.
    _download: Option<TempDir>,
}

pub fn url(input: &Path) -> Result<Option<&str>> {
    let Some(text) = input.to_str() else {
        return Ok(None);
    };
    let Some((scheme, rest)) = text.split_once("://") else {
        return Ok(None);
    };
    if scheme.contains('/') || input.is_file() {
        return Ok(None);
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("Use an http:// or https:// video URL, or a local file".into());
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || text.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Invalid video URL. Use a quoted http:// or https:// link".into());
    }
    Ok(Some(text))
}

pub fn resolve(
    input: &Path,
    terminal: &mut Terminal,
    dns: DnsMode,
    proxy: Option<&str>,
) -> Result<Option<Source>> {
    if let Some(url) = url(input)? {
        return download(url, terminal, dns, proxy);
    }
    let path = input
        .canonicalize()
        .map_err(|e| format!("Cannot open {}: {e}", input.display()))?;
    if !path.is_file() {
        return Err("The input must be a regular video file".into());
    }
    let export_directory = path.parent().unwrap().join("ascii-exports");
    Ok(Some(Source {
        path,
        export_directory,
        _download: None,
    }))
}

#[derive(Clone, Copy, Debug, Default)]
struct Progress {
    downloaded: f64,
    total: Option<f64>,
    speed: Option<f64>,
    eta: Option<f64>,
}

fn number(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

impl Progress {
    fn parse(line: &str) -> Option<Self> {
        let fields: Vec<_> = line.strip_prefix(PROGRESS)?.split('|').collect();
        if fields.len() != 5 {
            return None;
        }
        Some(Self {
            downloaded: number(fields[0]).unwrap_or(0.0),
            total: number(fields[1])
                .filter(|n| *n > 0.0)
                .or_else(|| number(fields[2]).filter(|n| *n > 0.0)),
            speed: number(fields[3]).filter(|n| *n > 0.0),
            eta: number(fields[4]),
        })
    }

    fn percent(self) -> Option<u8> {
        self.total
            .map(|total| (self.downloaded / total * 100.0).clamp(0.0, 100.0) as u8)
    }
}

fn bytes(value: f64) -> String {
    let mut value = value;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if value < 1024.0 || unit == "GiB" {
            return format!("{value:.1} {unit}");
        }
        value /= 1024.0;
    }
    unreachable!()
}

fn draw(
    progress: Option<Progress>,
    finalizing: bool,
    tick: usize,
    clear: bool,
    notice: Option<&str>,
) -> Result<()> {
    let (cols, rows) = terminal::size();
    let spinner = ['|', '/', '-', '\\'][tick % 4];
    let bar = if finalizing {
        format!("Preparing playback {spinner}")
    } else if let Some(percent) = progress.and_then(Progress::percent) {
        render::labelled_progress(cols, "Downloading", percent, false)
    } else {
        format!("Downloading {spinner}  (waiting for size)")
    };
    let details = progress
        .map(|p| {
            let mut text = bytes(p.downloaded);
            if let Some(total) = p.total {
                text += &format!(" / {}", bytes(total));
            }
            if let Some(speed) = p.speed {
                text += &format!("  {}/s", bytes(speed));
            }
            if let Some(eta) = p.eta {
                text += &format!("  ETA {}:{:02}", eta as u64 / 60, eta as u64 % 60);
            }
            text
        })
        .unwrap_or_else(|| notice.unwrap_or("Fetching video information...").to_owned());
    let top = rows.saturating_sub(4) / 2;
    let lines: Vec<_> = [
        "ASCII Player | Online video".to_owned(),
        bar,
        details,
        "q / Ctrl-C: cancel".to_owned(),
    ]
    .into_iter()
    .enumerate()
    .take(usize::from(rows))
    .map(|(index, text)| (top + index as u16, text))
    .collect();
    let mut out = io::stdout().lock();
    if clear {
        out.write_all(b"\x1b[0m\x1b[40m\x1b[2J\x1b[H")?;
    }
    render::draw_overlays(&mut out, cols, &lines)?;
    out.flush()?;
    Ok(())
}

struct Downloader {
    child: Child,
    events: Option<Receiver<String>>,
    readers: Vec<JoinHandle<()>>,
    finished: bool,
}

fn read_lines(mut pipe: impl Read, sender: SyncSender<String>) {
    let mut chunk = [0; 4096];
    let mut pending = Vec::new();
    loop {
        let count = match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for byte in &chunk[..count] {
            if matches!(byte, b'\n' | b'\r') {
                if !pending.is_empty()
                    && sender
                        .send(String::from_utf8_lossy(&pending).into_owned())
                        .is_err()
                {
                    return;
                }
                pending.clear();
            } else if pending.len() < 16384 {
                pending.push(*byte);
            }
        }
    }
    if !pending.is_empty() {
        let _ = sender.send(String::from_utf8_lossy(&pending).into_owned());
    }
}

impl Downloader {
    fn start(
        url: &str,
        directory: &Path,
        proxy: Option<&str>,
        relay: Option<&Relay>,
    ) -> Result<Self> {
        let help = Command::new("yt-dlp").args(["--ignore-config", "--help"]).output()
            .map_err(|error| format!("Online videos need yt-dlp. Install it and a supported JavaScript runtime for YouTube (recommended: Deno): {error}"))?;
        if !help.status.success() {
            return Err("yt-dlp could not start; install or update yt-dlp".into());
        }
        let help = String::from_utf8_lossy(&help.stdout);
        let mut command = Command::new("yt-dlp");
        command.args([
            "--ignore-config", "--no-playlist", "--playlist-items", "1", "--no-simulate",
            "--newline", "--progress", "--color", "never", "--no-cache-dir",
            "--socket-timeout", "15", "--retries", "3", "--fragment-retries", "3",
            "--extractor-retries", "1",
            "--match-filter", "!is_live", "--merge-output-format", "mkv",
            "--progress-template", "download:ASCII_PROGRESS:%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s",
            "--progress-template", "postprocess:ASCII_POSTPROCESS:%(progress.status)s",
            "--print", "after_move:ASCII_FILE:%(filepath)j",
            "--paths",
        ]).arg(directory).args(["--output", "%(title).100B [%(id)s].%(ext)s"]);
        if help.contains("--progress-delta") {
            command.args(["--progress-delta", "0.2"]);
        }
        // Deno is enabled by yt-dlp by default; enable Node as a fallback on
        // versions that support external JavaScript runtimes.
        if help.contains("--js-runtimes") {
            command.args(["--js-runtimes", "node"]);
        }
        if let Some(proxy) = proxy {
            command.args(["--proxy", proxy]);
        } else if let Some(relay) = relay {
            relay.configure(&mut command);
        }
        let child = command
            .arg("--")
            .arg(url)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (sender, events) = mpsc::sync_channel(128);
        let mut downloader = Self {
            child,
            events: Some(events),
            readers: Vec::new(),
            finished: false,
        };
        let stdout = downloader
            .child
            .stdout
            .take()
            .ok_or("yt-dlp stdout is unavailable")?;
        let stderr = downloader
            .child
            .stderr
            .take()
            .ok_or("yt-dlp stderr is unavailable")?;
        let second = sender.clone();
        downloader.readers.push(
            thread::Builder::new()
                .name("ascii-download-stdout".into())
                .spawn(move || read_lines(stdout, sender))?,
        );
        downloader.readers.push(
            thread::Builder::new()
                .name("ascii-download-stderr".into())
                .spawn(move || read_lines(stderr, second))?,
        );
        Ok(downloader)
    }
}

impl Drop for Downloader {
    fn drop(&mut self) {
        self.events.take();
        if !self.finished {
            // SAFETY: this live child was started in its own process group.
            // Kill its group as well as the child so FFmpeg/JS helpers stop too.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}

fn is_dns_failure(diagnostic: &str) -> bool {
    let lower = diagnostic.to_ascii_lowercase();
    [
        "failed to resolve",
        "name or service not known",
        "temporary failure in name resolution",
        "getaddrinfo failed",
        "nodename nor servname provided",
        "dns lookup failed",
    ]
    .iter()
    .any(|message| lower.contains(message))
}

fn failure_message(diagnostic: &str) -> String {
    if is_dns_failure(diagnostic) {
        let detail = diagnostic
            .lines()
            .rev()
            .find(|line| line.starts_with("ERROR:"))
            .or_else(|| {
                diagnostic
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
            })
            .unwrap_or_default();
        format!(
            "DNS lookup failed: the system could not resolve the video server's address.\n\
             Check system/router DNS and VPN DNS routing. Your browser may use a separate DNS-over-HTTPS resolver.\n\
             Updating yt-dlp will not fix this DNS error.\n{detail}"
        )
    } else {
        format!(
            "yt-dlp could not download this video.\n{}",
            diagnostic.trim()
        )
    }
}

fn download(
    url: &str,
    terminal: &mut Terminal,
    dns: DnsMode,
    proxy: Option<&str>,
) -> Result<Option<Source>> {
    let external_proxy = proxy.is_some() || network::has_proxy();
    if dns == DnsMode::Doh && external_proxy {
        return Err("--dns doh cannot replace an explicit/environment proxy. Use --dns auto or --dns system with your proxy".into());
    }
    let directory = tempfile::Builder::new()
        .prefix("ascii-download-")
        .tempdir()?;
    terminal::set_title(&mut io::stdout(), "ASCII Player | Downloading")?;
    draw(None, false, 0, true, None)?;
    let mut relay = if dns == DnsMode::Doh {
        Some(Relay::start(dns).map_err(|error| format!("Cannot start local DNS relay: {error}"))?)
    } else {
        None
    };
    let mut retried = dns == DnsMode::Doh;
    let mut notice = None;
    let mut downloader = Downloader::start(url, directory.path(), proxy, relay.as_ref())?;
    let mut progress = None;
    let mut finalizing = false;
    let mut filename = None;
    let mut diagnostic = String::new();
    let mut size = terminal::size();
    let mut tick = 0;
    let mut last_draw = Instant::now();
    loop {
        if terminal::interrupted() || terminal.keys()?.contains(&Key::Quit) {
            return Ok(None);
        }
        let receiver = downloader.events.as_ref().unwrap();
        let mut closed = false;
        for _ in 0..128 {
            let line = match receiver.try_recv() {
                Ok(line) => line,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            };
            if let Some(update) = Progress::parse(&line) {
                progress = Some(update);
                finalizing = false;
            } else if line.starts_with(POSTPROCESS) {
                finalizing = true;
            } else if let Some(path) = line.strip_prefix(FILE) {
                filename = Some(serde_json::from_str::<String>(path).map(PathBuf::from)?);
                finalizing = true;
            } else {
                if diagnostic.len() > 8192 {
                    diagnostic.clear();
                }
                diagnostic.extend(line.chars().filter(|c| !c.is_control()));
                diagnostic.push('\n');
            }
        }
        // Drain both streams before reaping: retain the PID while helpers may
        // still be writing, and never lose the final after_move filename.
        if closed && let Some(status) = downloader.child.try_wait()? {
            downloader.finished = true;
            if !status.success() {
                if dns == DnsMode::Auto
                    && !retried
                    && !external_proxy
                    && is_dns_failure(&diagnostic)
                {
                    drop(downloader);
                    relay = Some(Relay::start(DnsMode::Auto).map_err(|error| format!("{}\nAutomatic DNS recovery could not start a local relay: {error}. Use --dns system to disable recovery.", failure_message(&diagnostic)))?);
                    retried = true;
                    notice = Some("Retrying with HTTPS DNS recovery...");
                    progress = None;
                    finalizing = false;
                    filename = None;
                    diagnostic.clear();
                    draw(None, false, tick, true, notice)?;
                    downloader = Downloader::start(url, directory.path(), None, relay.as_ref())?;
                    continue;
                }
                if let Some(error) = relay.as_ref().and_then(Relay::last_error) {
                    diagnostic.push_str(&format!("\nERROR: {error}"));
                }
                return Err(failure_message(&diagnostic).into());
            }
            break;
        }
        let new_size = terminal::size();
        if new_size != size || last_draw.elapsed() >= Duration::from_millis(100) {
            draw(progress, finalizing, tick, new_size != size, notice)?;
            size = new_size;
            tick += 1;
            last_draw = Instant::now();
        }
        thread::sleep(Duration::from_millis(20));
    }
    let path = filename.ok_or("yt-dlp returned no video. Live streams are unsupported; use a link to a single available video")?.canonicalize()?;
    if !path.starts_with(directory.path().canonicalize()?) || !path.is_file() {
        return Err("yt-dlp returned a path outside the temporary download directory".into());
    }
    Ok(Some(Source {
        path,
        export_directory: std::env::current_dir()?.join("ascii-exports"),
        _download: Some(directory),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dns_failure_explains_network_cause_without_repeating_retries() {
        let diagnostic = "WARNING: Failed to resolve 'www.youtube.com'. Retrying (1/3)...\nERROR: [youtube] Failed to resolve 'www.youtube.com': Name or service not known\n";
        let message = failure_message(diagnostic);
        assert!(message.starts_with("DNS lookup failed:"));
        assert!(message.contains("DNS-over-HTTPS"));
        assert!(!message.contains("Retrying"));
        assert!(!message.contains("Check the URL and update"));
        let message = failure_message("ERROR: HTTP Error 404: video not found");
        assert!(message.contains("HTTP Error 404"));
        assert!(!message.contains("DNS lookup failed"));
    }
    #[test]
    fn recognizes_urls_without_changing_local_paths() {
        for text in [
            "https://www.youtube.com/watch?v=abc&list=xyz",
            "https://vm.tiktok.com/abc/",
            "http://localhost:8000/video.mp4",
        ] {
            assert_eq!(url(Path::new(text)).unwrap(), Some(text));
        }
        for text in ["video.mp4", "videos/clip.gif", "/tmp/a:b.mp4"] {
            assert!(url(Path::new(text)).unwrap().is_none());
        }
        for text in [
            "ftp://example.com/video",
            "https:///video",
            "https://example.com/\nvideo",
        ] {
            assert!(url(Path::new(text)).is_err());
        }
    }
    #[test]
    fn progress_accepts_unknown_and_estimated_sizes() {
        let p = Progress::parse("ASCII_PROGRESS:50|NA|100|10|5").unwrap();
        assert_eq!(p.percent(), Some(50));
        assert_eq!(p.speed, Some(10.0));
        assert_eq!(
            Progress::parse("ASCII_PROGRESS:12|NA|NA|NA|NA")
                .unwrap()
                .percent(),
            None
        );
        assert!(Progress::parse("garbage").is_none());
        assert_eq!(
            Progress::parse("ASCII_PROGRESS:500|100|NA|inf|NaN")
                .unwrap()
                .percent(),
            Some(100)
        );
    }
}
