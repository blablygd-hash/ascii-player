//! A per-download HTTP relay. TLS stays end to end; only failed public DNS
//! lookups use verified HTTPS resolvers. No system network settings are changed.
use clap::ValueEnum;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, Write},
    net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, ValueEnum)]
pub enum DnsMode {
    #[default]
    Auto,
    System,
    Doh,
}

pub fn has_proxy() -> bool {
    [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ]
    .iter()
    .any(|key| std::env::var(key).is_ok_and(|value| !value.is_empty()))
}

type Cached = (Instant, std::result::Result<Vec<IpAddr>, String>);
struct State {
    stop: AtomicBool,
    mode: DnsMode,
    auth: String,
    sockets: Mutex<HashMap<usize, Vec<TcpStream>>>,
    next: AtomicUsize,
    lookups: AtomicUsize,
    cache: Mutex<HashMap<String, Cached>>,
    error: Mutex<Option<String>>,
}

pub struct Relay {
    state: Arc<State>,
    worker: Option<JoinHandle<()>>,
    url: String,
}

impl Relay {
    pub fn start(mode: DnsMode) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let mut random = [0; 24];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let token: String = random.iter().map(|n| format!("{n:02x}")).collect();
        let state = Arc::new(State {
            stop: AtomicBool::new(false),
            mode,
            auth: format!(
                "Basic {}",
                crate::graphics::base64(format!("ascii:{token}").as_bytes())
            ),
            sockets: Mutex::new(HashMap::new()),
            next: AtomicUsize::new(0),
            lookups: AtomicUsize::new(0),
            cache: Mutex::new(HashMap::new()),
            error: Mutex::new(None),
        });
        let url = format!("http://ascii:{token}@{}", listener.local_addr()?);
        let shared = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("ascii-network-relay".into())
            .spawn(move || {
                let mut workers: Vec<JoinHandle<()>> = Vec::new();
                while !shared.stop.load(Ordering::Relaxed) {
                    let mut index = 0;
                    while index < workers.len() {
                        if workers[index].is_finished() {
                            let _ = workers.swap_remove(index).join();
                        } else {
                            index += 1;
                        }
                    }
                    match listener.accept() {
                        Ok((socket, _)) => {
                            if workers.len() >= 64 {
                                continue;
                            }
                            let context = Arc::clone(&shared);
                            if let Ok(worker) = thread::Builder::new()
                                .name("ascii-network-stream".into())
                                .spawn(move || {
                                    let _ = serve(socket, context);
                                })
                            {
                                workers.push(worker);
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10))
                        }
                        Err(_) => break,
                    }
                }
                for worker in workers {
                    let _ = worker.join();
                }
            })?;
        Ok(Self {
            state,
            worker: Some(worker),
            url,
        })
    }

    pub fn configure(&self, command: &mut Command) {
        // Environment keeps the ephemeral relay credential out of process argv.
        for key in [
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
        ] {
            command.env(key, &self.url);
        }
        command.env("no_proxy", "").env("NO_PROXY", "");
    }

    pub fn last_error(&self) -> Option<String> {
        self.state.error.lock().unwrap().clone()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Relaxed);
        for sockets in self.state.sockets.lock().unwrap().values() {
            for socket in sockets {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Connection {
    state: Arc<State>,
    id: usize,
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.state.sockets.lock().unwrap().remove(&self.id);
    }
}

struct Request {
    host: String,
    port: u16,
    tunnel: bool,
    head: Vec<u8>,
    pending: Vec<u8>,
}

fn authority(value: &str, default_port: u16) -> io::Result<(String, u16)> {
    let value = value.rsplit('@').next().unwrap_or_default();
    let (host, port) = if let Some(value) = value.strip_prefix('[') {
        let (host, suffix) = value
            .split_once(']')
            .ok_or_else(|| io::Error::other("Invalid IPv6 authority"))?;
        let port = if suffix.is_empty() {
            default_port
        } else {
            suffix
                .strip_prefix(':')
                .and_then(|v| v.parse().ok())
                .unwrap_or(0)
        };
        (host, port)
    } else if let Some((host, port)) = value.rsplit_once(':') {
        (host, port.parse().unwrap_or(0))
    } else {
        (value, default_port)
    };
    if host.is_empty()
        || host.len() > 253
        || host.chars().any(|c| c.is_control() || c.is_whitespace())
        || port == 0
    {
        return Err(io::Error::other("Invalid relay target"));
    }
    Ok((host.to_ascii_lowercase(), port))
}

fn parse_request(bytes: &[u8], auth: &str) -> io::Result<Request> {
    let end = bytes
        .windows(4)
        .position(|v| v == b"\r\n\r\n")
        .ok_or_else(|| io::Error::other("Incomplete HTTP header"))?
        + 4;
    let mut lines = bytes[..end]
        .split(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let first = std::str::from_utf8(lines.next().unwrap_or_default()).map_err(io::Error::other)?;
    let parts: Vec<_> = first.split_whitespace().collect();
    if parts.len() != 3 || !matches!(parts[2], "HTTP/1.1" | "HTTP/1.0") {
        return Err(io::Error::other("Invalid HTTP request"));
    }
    let headers: Vec<_> = lines
        .filter(|line| !line.is_empty())
        .map(|line| {
            let colon = line
                .iter()
                .position(|byte| *byte == b':')
                .ok_or_else(|| io::Error::other("Invalid HTTP header"))?;
            Ok((
                std::str::from_utf8(&line[..colon]).map_err(io::Error::other)?,
                &line[colon + 1..],
            ))
        })
        .collect::<io::Result<_>>()?;
    if !headers.iter().any(|(key, value)| {
        key.eq_ignore_ascii_case("proxy-authorization")
            && std::str::from_utf8(value).is_ok_and(|value| value.trim() == auth)
    }) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Relay authentication required",
        ));
    }
    let tunnel = parts[0] == "CONNECT";
    let (host, port, path) = if tunnel {
        let (host, port) = authority(parts[1], 443)?;
        (host, port, "".to_owned())
    } else {
        let value = parts[1]
            .strip_prefix("http://")
            .ok_or_else(|| io::Error::other("Expected an absolute HTTP URL"))?;
        let split = value.find(['/', '?', '#']).unwrap_or(value.len());
        let (host, port) = authority(&value[..split], 80)?;
        let path = &value[split..];
        let path = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        (host, port, path)
    };
    let mut head = Vec::new();
    if !tunnel {
        write!(head, "{} {path} {}\r\n", parts[0], parts[2])?;
        for (key, value) in headers {
            if [
                "proxy-authorization",
                "proxy-connection",
                "connection",
                "keep-alive",
            ]
            .iter()
            .any(|name| key.eq_ignore_ascii_case(name))
            {
                continue;
            }
            write!(head, "{key}:")?;
            head.extend_from_slice(value);
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"Connection: close\r\n\r\n");
    }
    Ok(Request {
        host,
        port,
        tunnel,
        head,
        pending: bytes[end..].to_vec(),
    })
}

fn serve(mut client: TcpStream, state: Arc<State>) -> io::Result<()> {
    let id = state.next.fetch_add(1, Ordering::Relaxed);
    let guard = Connection {
        state: Arc::clone(&state),
        id,
    };
    state
        .sockets
        .lock()
        .unwrap()
        .insert(id, vec![client.try_clone()?]);
    if state.stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    client.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut head = Vec::new();
    let mut buffer = [0; 2048];
    while !head.windows(4).any(|v| v == b"\r\n\r\n") {
        let n = client.read(&mut buffer)?;
        if n == 0 || head.len() + n > 32768 {
            return Err(io::Error::other("Relay header too large or disconnected"));
        }
        head.extend_from_slice(&buffer[..n]);
    }
    let request = match parse_request(&head, &state.auth) {
        Ok(request) => request,
        Err(error) => {
            client.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            return Err(error);
        }
    };
    let addresses = resolve(&request.host, &state);
    let remote = addresses.and_then(|addresses| {
        let mut last = io::Error::other("No usable server address");
        for ip in addresses.iter().take(6) {
            if state.stop.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
            }
            match TcpStream::connect_timeout(
                &SocketAddr::new(*ip, request.port),
                Duration::from_secs(2),
            ) {
                Ok(socket) => return Ok(socket),
                Err(error) => last = error,
            }
        }
        Err(last)
    });
    let mut remote = match remote {
        Ok(socket) => socket,
        Err(error) => {
            *state.error.lock().unwrap() = Some(format!("{}: {error}", request.host));
            let _ = client.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return Err(error);
        }
    };
    state
        .sockets
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .push(remote.try_clone()?);
    if state.stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    *state.error.lock().unwrap() = None;
    client.set_read_timeout(Some(Duration::from_secs(30)))?;
    remote.set_read_timeout(Some(Duration::from_secs(30)))?;
    remote.set_write_timeout(Some(Duration::from_secs(30)))?;
    if request.tunnel {
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    } else {
        remote.write_all(&request.head)?;
    }
    remote.write_all(&request.pending)?;
    let mut incoming = client.try_clone()?;
    let mut outgoing = remote.try_clone()?;
    let upload = thread::Builder::new()
        .name("ascii-network-upload".into())
        .spawn(move || {
            let _ = io::copy(&mut incoming, &mut outgoing);
            let _ = outgoing.shutdown(Shutdown::Write);
        })?;
    let _ = io::copy(&mut remote, &mut client);
    let _ = remote.shutdown(Shutdown::Both);
    let _ = client.shutdown(Shutdown::Both);
    let _ = upload.join();
    drop(guard);
    Ok(())
}

fn public_name(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    host.parse::<IpAddr>().is_err()
        && host.contains('.')
        && host.len() <= 253
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        && ![
            ".local",
            ".localhost",
            ".internal",
            ".lan",
            ".home",
            ".home.arpa",
            ".onion",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix))
}

fn system_lookup(host: &str, state: &Arc<State>) -> io::Result<Vec<IpAddr>> {
    if state.lookups.fetch_add(1, Ordering::Relaxed) >= 8 {
        state.lookups.fetch_sub(1, Ordering::Relaxed);
        return Err(io::Error::other("System DNS is busy"));
    }
    let host = host.to_owned();
    let shared = Arc::clone(state);
    let (tx, rx) = mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name("ascii-system-dns".into())
        .spawn(move || {
            let result = (host.as_str(), 0)
                .to_socket_addrs()
                .map(|values| values.map(|v| v.ip()).collect());
            shared.lookups.fetch_sub(1, Ordering::Relaxed);
            let _ = tx.send(result);
        });
    if let Err(error) = worker {
        state.lookups.fetch_sub(1, Ordering::Relaxed);
        return Err(error);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !state.stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "System DNS lookup timed out",
    ))
}

fn resolve(host: &str, state: &Arc<State>) -> io::Result<Vec<IpAddr>> {
    if let Ok(ip) = host.parse() {
        return Ok(vec![ip]);
    }
    if let Some((expires, value)) = state.cache.lock().unwrap().get(host)
        && *expires > Instant::now()
    {
        return value.clone().map_err(io::Error::other);
    }
    let result = if state.mode != DnsMode::Doh || !public_name(host) {
        system_lookup(host, state).map(|ips| (ips, 60))
    } else {
        Err(io::Error::other("DoH requested"))
    };
    let result = if public_name(host) && state.mode != DnsMode::System && result.is_err() {
        doh_lookup(host, state)
    } else {
        result
    };
    let (value, ttl) = match result {
        Ok((ips, ttl)) if !ips.is_empty() => (Ok(ips), ttl.clamp(1, 300)),
        Ok(_) => (
            Err(format!("DNS lookup failed for {host}: no addresses")),
            5,
        ),
        Err(error) => (Err(format!("DNS lookup failed for {host}: {error}")), 5),
    };
    let mut cache = state.cache.lock().unwrap();
    if cache.len() >= 256 {
        cache.retain(|_, (expires, _)| *expires > Instant::now());
    }
    if cache.len() >= 256 {
        cache.clear();
    }
    cache.insert(
        host.to_owned(),
        (Instant::now() + Duration::from_secs(ttl), value.clone()),
    );
    value.map_err(io::Error::other)
}

fn parse_answer(body: &[u8], host: &str, record: u64) -> io::Result<(Vec<IpAddr>, u64)> {
    let data: Value = serde_json::from_slice(body).map_err(io::Error::other)?;
    if data["Status"] == 3 {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "DNS name does not exist (NXDOMAIN)",
        ));
    }
    if data["Status"] != 0 || data["TC"] == true {
        return Err(io::Error::other(
            "DoH resolver returned an incomplete or failed response",
        ));
    }
    let question = &data["Question"][0];
    if !question["name"].as_str().is_some_and(|name| {
        name.trim_end_matches('.')
            .eq_ignore_ascii_case(host.trim_end_matches('.'))
    }) || question["type"].as_u64() != Some(record)
    {
        return Err(io::Error::other("DoH response does not match the query"));
    }
    let mut ips = Vec::new();
    let mut ttl = 300;
    for answer in data["Answer"].as_array().into_iter().flatten() {
        ttl = ttl.min(answer["TTL"].as_u64().unwrap_or(30));
        if answer["type"].as_u64() != Some(record) {
            continue;
        }
        if let Some(ip) = answer["data"]
            .as_str()
            .and_then(|v| v.parse::<IpAddr>().ok())
            && ((record == 1 && ip.is_ipv4()) || (record == 28 && ip.is_ipv6()))
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && !ips.contains(&ip)
        {
            ips.push(ip);
        }
    }
    ips.truncate(6);
    Ok((ips, ttl))
}

struct Curl(Child);
impl Drop for Curl {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn query(
    endpoint: &str,
    seed: &str,
    host: &str,
    record: u64,
    state: &State,
) -> io::Result<(Vec<IpAddr>, u64)> {
    let provider = endpoint
        .strip_prefix("https://")
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    let mut output = tempfile::tempfile()?;
    let mut child = Curl(
        Command::new("curl")
            .args([
                "--disable",
                "--silent",
                "--show-error",
                "--fail",
                "--proto",
                "=https",
                "--noproxy",
                "*",
                "--connect-timeout",
                "2",
                "--max-time",
                "4",
                "--max-filesize",
                "65536",
                "--header",
                "Accept: application/dns-json",
                "--resolve",
            ])
            .arg(format!("{provider}:443:{seed}"))
            .arg(format!(
                "{endpoint}?name={host}&type={record}&edns_client_subnet=0.0.0.0/0"
            ))
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                io::Error::other(format!("Automatic DNS recovery needs curl: {error}"))
            })?,
    );
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if state.stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
        }
        if let Some(status) = child.0.try_wait()? {
            if !status.success() {
                return Err(io::Error::other(format!(
                    "Verified HTTPS DNS request to {provider} failed"
                )));
            }
            break;
        }
        if Instant::now() > deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTPS DNS request timed out",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
    output.rewind()?;
    let mut bytes = Vec::new();
    output.take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(io::Error::other("DoH response too large"));
    }
    parse_answer(&bytes, host, record)
}

fn doh_lookup(host: &str, state: &State) -> io::Result<(Vec<IpAddr>, u64)> {
    let mut last = io::Error::other("No HTTPS DNS resolver available");
    for (endpoint, seed) in [
        ("https://cloudflare-dns.com/dns-query", "1.1.1.1"),
        ("https://dns.google/resolve", "8.8.8.8"),
    ] {
        match query(endpoint, seed, host, 1, state).and_then(|answer| {
            if answer.0.is_empty() {
                query(endpoint, seed, host, 28, state)
            } else {
                Ok(answer)
            }
        }) {
            Ok((ips, ttl)) if !ips.is_empty() => return Ok((ips, ttl)),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "DoH returned no addresses",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(error),
            Err(error) => last = error,
        }
        if state.stop.load(Ordering::Relaxed) {
            break;
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_relay_secrets_from_http_and_preserves_request_body() {
        let request = parse_request(b"POST http://video.example/api HTTP/1.1\r\nHost: video.example\r\nCookie: value=\xff\r\nProxy-Authorization: Basic secret\r\nProxy-Connection: keep-alive\r\nContent-Length: 2\r\n\r\n{}", "Basic secret").unwrap();
        assert_eq!(
            (request.host.as_str(), request.port, request.tunnel),
            ("video.example", 80, false)
        );
        assert!(
            request
                .head
                .windows(b"Cookie: value=\xff".len())
                .any(|part| part == b"Cookie: value=\xff")
        );
        let head = String::from_utf8_lossy(&request.head);
        assert!(head.starts_with("POST /api HTTP/1.1"));
        assert!(!head.to_lowercase().contains("proxy-authorization"));
        assert!(!head.contains("secret"));
        assert_eq!(request.pending, b"{}");
        assert!(
            parse_request(b"CONNECT example.com:443 HTTP/1.1\r\n\r\n", "Basic secret").is_err()
        );
        let request = parse_request(
            b"CONNECT [::1]:8443 HTTP/1.1\r\nProxy-Authorization: Basic secret\r\n\r\n",
            "Basic secret",
        )
        .unwrap();
        assert!(request.tunnel && request.host == "::1" && request.port == 8443);
    }
    #[test]
    fn local_names_never_go_to_public_resolvers() {
        for name in [
            "localhost",
            "printer",
            "nas.local",
            "intranet.lan",
            "server.home.arpa",
            "a.onion",
            "127.0.0.1",
            "192.168.1.1",
            "::1",
        ] {
            assert!(!public_name(name), "{name}");
        }
        for name in ["www.youtube.com", "vm.tiktok.com", "media.example.net"] {
            assert!(public_name(name));
        }
    }
    #[test]
    fn validates_dns_answers_and_respects_record_types_and_ttl() {
        let data = br#"{"Status":0,"Question":[{"name":"video.example.","type":1}],"Answer":[{"type":5,"TTL":10,"data":"cdn.example."},{"type":1,"TTL":30,"data":"203.0.113.1"},{"type":1,"TTL":30,"data":"not an IP"}]}"#;
        let (ips, ttl) = parse_answer(data, "video.example", 1).unwrap();
        assert_eq!(ips, vec!["203.0.113.1".parse::<IpAddr>().unwrap()]);
        assert_eq!(ttl, 10);
        assert!(parse_answer(data, "different.example", 1).is_err());
        assert!(parse_answer(data, "video.example", 28).is_err());
        assert_eq!(
            parse_answer(br#"{"Status":3}"#, "a.example", 1)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}
