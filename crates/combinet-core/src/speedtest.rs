//! Download speed test: fetches a test file from a public server over every
//! online connection at the same time, so the user sees each link's speed and
//! the combined total.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::bind::connect_via;
use crate::links::LinkKind;

/// Parallel downloads per connection; one TCP stream rarely fills a fast link.
const STREAMS_PER_LINK: usize = 4;
/// A test stops after this long even if the file is not finished.
pub const TEST_DURATION: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestSize {
    Mb10,
    Mb100,
    Gb1,
}

impl TestSize {
    pub const ALL: [TestSize; 3] = [TestSize::Mb10, TestSize::Mb100, TestSize::Gb1];

    pub fn label(self) -> &'static str {
        match self {
            TestSize::Mb10 => "10 MB",
            TestSize::Mb100 => "100 MB",
            TestSize::Gb1 => "1 GB",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Host {
    /// OVHcloud proof servers: https://HOST/files/{10Mb,100Mb,1Gb}.dat
    Ovh(&'static str),
    /// Vultr looking-glass servers: http://HOST/vultr.com.{100MB,1000MB}.bin
    Vultr(&'static str),
}

/// A public server that hosts speed test files.
#[derive(Clone, Copy, Debug)]
pub struct SpeedServer {
    pub provider: &'static str,
    pub city: &'static str,
    host: Host,
}

impl SpeedServer {
    pub fn label(&self) -> String {
        format!("{} · {}", self.provider, self.city)
    }

    pub fn url(&self, size: TestSize) -> String {
        match self.host {
            Host::Ovh(h) => {
                let file = match size {
                    TestSize::Mb10 => "10Mb",
                    TestSize::Mb100 => "100Mb",
                    TestSize::Gb1 => "1Gb",
                };
                format!("https://{h}/files/{file}.dat")
            }
            Host::Vultr(h) => {
                // Vultr has no 10 MB file; the test is time-limited anyway.
                let file = match size {
                    TestSize::Mb10 | TestSize::Mb100 => "100MB",
                    TestSize::Gb1 => "1000MB",
                };
                format!("http://{h}/vultr.com.{file}.bin")
            }
        }
    }
}

pub const SERVERS: &[SpeedServer] = &[
    SpeedServer { provider: "OVHcloud", city: "Mumbai, India", host: Host::Ovh("bom.proof.ovh.net") },
    SpeedServer { provider: "OVHcloud", city: "Singapore", host: Host::Ovh("sgp.proof.ovh.net") },
    SpeedServer { provider: "OVHcloud", city: "Sydney, Australia", host: Host::Ovh("syd.proof.ovh.net") },
    SpeedServer { provider: "OVHcloud", city: "Roubaix, France", host: Host::Ovh("proof.ovh.net") },
    SpeedServer { provider: "OVHcloud", city: "Beauharnois, Canada", host: Host::Ovh("proof.ovh.ca") },
    SpeedServer { provider: "OVHcloud", city: "Vint Hill, USA", host: Host::Ovh("proof.ovh.us") },
    SpeedServer { provider: "Vultr", city: "Mumbai, India", host: Host::Vultr("bom-in-ping.vultr.com") },
    SpeedServer { provider: "Vultr", city: "Delhi, India", host: Host::Vultr("del-in-ping.vultr.com") },
    SpeedServer { provider: "Vultr", city: "Bangalore, India", host: Host::Vultr("blr-in-ping.vultr.com") },
    SpeedServer { provider: "Vultr", city: "Singapore", host: Host::Vultr("sgp-ping.vultr.com") },
    SpeedServer { provider: "Vultr", city: "Tokyo, Japan", host: Host::Vultr("hnd-jp-ping.vultr.com") },
    SpeedServer { provider: "Vultr", city: "Frankfurt, Germany", host: Host::Vultr("fra-de-ping.vultr.com") },
    SpeedServer { provider: "Vultr", city: "London, UK", host: Host::Vultr("lon-gb-ping.vultr.com") },
    SpeedServer { provider: "Vultr", city: "Los Angeles, USA", host: Host::Vultr("lax-ca-us-ping.vultr.com") },
];

// ------------------------------------------------------------ results

#[derive(Clone, Debug, PartialEq)]
pub enum LinkTestStatus {
    Connecting,
    Downloading,
    Done,
    Failed(String),
}

/// One connection's result, live while the test runs.
#[derive(Clone, Debug)]
pub struct LinkSpeed {
    pub id: String,
    pub name: String,
    pub kind: LinkKind,
    /// Time to open a TCP connection to the server.
    pub ping_ms: Option<u32>,
    pub bytes: u64,
    /// Average download speed in bytes per second.
    pub bps: f64,
    pub status: LinkTestStatus,
}

#[derive(Clone, Debug)]
pub struct SpeedTestSnapshot {
    pub server: String,
    pub size: TestSize,
    pub running: bool,
    pub elapsed: Duration,
    pub links: Vec<LinkSpeed>,
    /// Sum of all links, bytes per second.
    pub total_bps: f64,
    pub total_bytes: u64,
    pub error: Option<String>,
}

impl SpeedTestSnapshot {
    /// 0..=1 through the time-limited test.
    pub fn progress(&self) -> f32 {
        if !self.running {
            return 1.0;
        }
        (self.elapsed.as_secs_f32() / TEST_DURATION.as_secs_f32()).min(1.0)
    }
}

/// "94.3 Mbps"
pub fn format_mbps(bytes_per_sec: f64) -> String {
    let mbps = bytes_per_sec * 8.0 / 1e6;
    if mbps >= 100.0 {
        format!("{mbps:.0} Mbps")
    } else if mbps >= 10.0 {
        format!("{mbps:.1} Mbps")
    } else {
        format!("{mbps:.2} Mbps")
    }
}

// ------------------------------------------------------------ running

/// A connection the test runs over: (id, name, kind, interface index, source IP).
pub(crate) type Route = (String, String, LinkKind, u32, Ipv4Addr);

struct LinkRun {
    id: String,
    name: String,
    kind: LinkKind,
    bytes: AtomicU64,
    inner: Mutex<LinkRunInner>,
}

struct LinkRunInner {
    ping_ms: Option<u32>,
    first_byte: Option<Instant>,
    last_byte: Option<Instant>,
    status: LinkTestStatus,
}

pub(crate) struct SpeedTestRun {
    server: String,
    size: TestSize,
    started: Instant,
    finished: Mutex<Option<Instant>>,
    cancel: AtomicBool,
    links: Vec<Arc<LinkRun>>,
    error: Mutex<Option<String>>,
}

impl SpeedTestRun {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> SpeedTestSnapshot {
        let finished = *self.finished.lock().unwrap();
        let now = finished.unwrap_or_else(Instant::now);
        let links: Vec<LinkSpeed> = self
            .links
            .iter()
            .map(|l| {
                let inner = l.inner.lock().unwrap();
                let bytes = l.bytes.load(Ordering::Relaxed);
                let end = if finished.is_some() { inner.last_byte.unwrap_or(now) } else { now };
                let bps = match inner.first_byte {
                    Some(first) => {
                        let secs = end.saturating_duration_since(first).as_secs_f64().max(0.25);
                        bytes as f64 / secs
                    }
                    None => 0.0,
                };
                LinkSpeed {
                    id: l.id.clone(),
                    name: l.name.clone(),
                    kind: l.kind,
                    ping_ms: inner.ping_ms,
                    bytes,
                    bps,
                    status: inner.status.clone(),
                }
            })
            .collect();
        SpeedTestSnapshot {
            server: self.server.clone(),
            size: self.size,
            running: finished.is_none(),
            elapsed: now.saturating_duration_since(self.started),
            total_bps: links.iter().map(|l| l.bps).sum(),
            total_bytes: links.iter().map(|l| l.bytes).sum(),
            links,
            error: self.error.lock().unwrap().clone(),
        }
    }
}

pub(crate) fn start(
    runtime: &tokio::runtime::Runtime,
    server: SpeedServer,
    size: TestSize,
    routes: Vec<Route>,
) -> Arc<SpeedTestRun> {
    let run = Arc::new(SpeedTestRun {
        server: server.label(),
        size,
        started: Instant::now(),
        finished: Mutex::new(None),
        cancel: AtomicBool::new(false),
        links: routes
            .iter()
            .map(|(id, name, kind, _, _)| {
                Arc::new(LinkRun {
                    id: id.clone(),
                    name: name.clone(),
                    kind: *kind,
                    bytes: AtomicU64::new(0),
                    inner: Mutex::new(LinkRunInner {
                        ping_ms: None,
                        first_byte: None,
                        last_byte: None,
                        status: LinkTestStatus::Connecting,
                    }),
                })
            })
            .collect(),
        error: Mutex::new(None),
    });

    if routes.is_empty() {
        *run.error.lock().unwrap() = Some("None of the selected connections is connected.".into());
        *run.finished.lock().unwrap() = Some(Instant::now());
        return run;
    }

    let url = server.url(size);
    let deadline = run.started + TEST_DURATION;
    let task_run = run.clone();
    runtime.spawn(async move {
        let mut tasks = Vec::new();
        for ((_, _, _, index, ip), link) in routes.into_iter().zip(task_run.links.iter().cloned()) {
            let url = url.clone();
            let run = task_run.clone();
            tasks.push(tokio::spawn(async move {
                test_link(&url, index, ip, &link, &run, deadline).await;
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        *task_run.finished.lock().unwrap() = Some(Instant::now());
    });
    run
}

async fn test_link(url: &str, index: u32, ip: Ipv4Addr, link: &Arc<LinkRun>, run: &Arc<SpeedTestRun>, deadline: Instant) {
    let mut streams = Vec::new();
    for _ in 0..STREAMS_PER_LINK {
        let url = url.to_string();
        let link = link.clone();
        let run = run.clone();
        streams.push(tokio::spawn(async move { download(&url, index, ip, &link, &run, deadline).await }));
    }
    let mut last_err = None;
    for s in streams {
        if let Ok(Err(e)) = s.await {
            last_err = Some(e);
        }
    }
    let mut inner = link.inner.lock().unwrap();
    inner.status = if link.bytes.load(Ordering::Relaxed) > 0 {
        LinkTestStatus::Done
    } else {
        LinkTestStatus::Failed(last_err.map(|e| e.to_string()).unwrap_or_else(|| "no data".into()))
    };
}

async fn download(
    url: &str,
    index: u32,
    ip: Ipv4Addr,
    link: &LinkRun,
    run: &SpeedTestRun,
    deadline: Instant,
) -> io::Result<()> {
    let (mut stream, early, connect_time) =
        tokio::time::timeout_at(deadline.into(), open_get(url, Some((index, ip))))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "server did not answer"))??;
    {
        let mut inner = link.inner.lock().unwrap();
        let ms = connect_time.as_millis() as u32;
        inner.ping_ms = Some(inner.ping_ms.map_or(ms, |p| p.min(ms)));
        if inner.status == LinkTestStatus::Connecting {
            inner.status = LinkTestStatus::Downloading;
        }
    }
    let record = |n: usize| {
        if n == 0 {
            return;
        }
        let now = Instant::now();
        let mut inner = link.inner.lock().unwrap();
        inner.first_byte.get_or_insert(now);
        inner.last_byte = Some(now);
        drop(inner);
        link.bytes.fetch_add(n as u64, Ordering::Relaxed);
    };
    record(early.len());
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if run.cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return Ok(());
        }
        let read = tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf)).await;
        match read {
            Err(_) => continue, // re-check deadline and cancel
            Ok(Ok(0)) => return Ok(()),
            Ok(Ok(n)) => record(n),
            Ok(Err(e)) => return Err(e),
        }
    }
}

// ------------------------------------------------------------ tiny HTTP client

async fn open_get(url: &str, route: Option<(u32, Ipv4Addr)>) -> io::Result<(Box<dyn Conn>, Vec<u8>, Duration)> {
    let (conn, early, connect_time, _) = open_get_with_head(url, route).await?;
    Ok((conn, early, connect_time))
}

pub(crate) trait Conn: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Conn for T {}

struct Url {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> io::Result<Url> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, format!("bad URL {url}"));
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(bad());
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| bad())?),
        None => (authority, if https { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err(bad());
    }
    Ok(Url { https, host: host.to_string(), port, path: path.to_string() })
}

/// GET `url` over the given link, following redirects. Returns the open body
/// stream, any body bytes already read, and the TCP connect time.
/// Also used by the updater; `head` is the response header block.
pub(crate) async fn open_get_with_head(
    url: &str,
    route: Option<(u32, Ipv4Addr)>,
) -> io::Result<(Box<dyn Conn>, Vec<u8>, Duration, String)> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let u = parse_url(&current)?;
        let addr = tokio::net::lookup_host((u.host.as_str(), u.port))
            .await?
            .find_map(|a| match a {
                SocketAddr::V4(v4) => Some(v4),
                _ => None,
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "server has no IPv4 address"))?;
        let started = Instant::now();
        let tcp = connect(route, addr).await?;
        let connect_time = started.elapsed();
        let mut conn: Box<dyn Conn> = if u.https {
            let tls = native_tls::TlsConnector::new().map_err(io::Error::other)?;
            let tls = tokio_native_tls::TlsConnector::from(tls);
            Box::new(tls.connect(&u.host, tcp).await.map_err(io::Error::other)?)
        } else {
            Box::new(tcp)
        };
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Combinet/{}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            u.path, u.host, env!("CARGO_PKG_VERSION")
        );
        conn.write_all(request.as_bytes()).await?;

        let mut buf = Vec::with_capacity(8192);
        let header_end = loop {
            let mut chunk = [0u8; 4096];
            let n = conn.read(&mut chunk).await?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "server closed the connection"));
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p + 4;
            }
            if buf.len() > 64 * 1024 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "response header too large"));
            }
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let status: u16 = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        match status {
            200 => return Ok((conn, buf[header_end..].to_vec(), connect_time, head)),
            301 | 302 | 303 | 307 | 308 => {
                let location = head
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.trim().eq_ignore_ascii_case("location").then(|| value.trim().to_string())
                    })
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "redirect without a location"))?;
                current = if location.starts_with("http://") || location.starts_with("https://") {
                    location
                } else {
                    let scheme = if u.https { "https" } else { "http" };
                    format!("{scheme}://{}:{}{}", u.host, u.port, location)
                };
            }
            other => {
                return Err(io::Error::other(format!("server answered HTTP {other}")));
            }
        }
    }
    Err(io::Error::other("too many redirects"))
}

async fn connect(route: Option<(u32, Ipv4Addr)>, addr: SocketAddrV4) -> io::Result<TcpStream> {
    match route {
        Some((index, ip)) => connect_via(index, ip, addr, CONNECT_TIMEOUT).await,
        None => tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let ovh = SERVERS.iter().find(|s| s.city == "Singapore" && s.provider == "OVHcloud").unwrap();
        assert_eq!(ovh.url(TestSize::Gb1), "https://sgp.proof.ovh.net/files/1Gb.dat");
        let vultr = SERVERS.iter().find(|s| s.city == "Mumbai, India" && s.provider == "Vultr").unwrap();
        assert_eq!(vultr.url(TestSize::Mb10), "http://bom-in-ping.vultr.com/vultr.com.100MB.bin");
        let u = parse_url("https://a.example:8443/x/y").unwrap();
        assert!(u.https && u.host == "a.example" && u.port == 8443 && u.path == "/x/y");
    }

    #[test]
    fn mbps() {
        assert_eq!(format_mbps(12_500_000.0), "100 Mbps");
        assert_eq!(format_mbps(375_000.0), "3.00 Mbps");
    }
}
