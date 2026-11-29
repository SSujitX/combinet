//! The set of internet connections, their health, traffic counters, and the
//! logic that decides which connection each new request uses.

use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tokio::net::TcpStream;

use crate::bind::connect_via;
use crate::links::{DiscoveredLink, discover};
use crate::settings::Priority;
use crate::snapshot::{LinkHealth, LinkSnapshot};

/// Probe targets for health checks (two providers, so one outage is not a link failure).
const PROBES: [SocketAddrV4; 2] = [
    SocketAddrV4::new(std::net::Ipv4Addr::new(1, 1, 1, 1), 443),
    SocketAddrV4::new(std::net::Ipv4Addr::new(8, 8, 8, 8), 443),
];
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
/// Wait this long, at least and at most, before also trying the next link.
const HEDGE_MIN: Duration = Duration::from_millis(400);
const HEDGE_MAX: Duration = Duration::from_millis(2000);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
/// A link is marked offline after this many failures in a row.
const FAILURES_TO_OFFLINE: u32 = 2;
/// Lowest capacity assumed for a link, in bytes per second (about 2 Mbit/s).
const MIN_WEIGHT: f64 = 250_000.0;
/// How long a name lookup is reused.
const DNS_TTL: Duration = Duration::from_secs(60);
/// If Windows has not answered a lookup by then, ask over the links too.
const DNS_HEDGE: Duration = Duration::from_millis(300);
/// Connect times up to this count as a fully healthy link.
const GOOD_LATENCY_MS: f64 = 250.0;
const STICKY_TTL: Duration = Duration::from_secs(600);
const PUBLIC_IP_EVERY: Duration = Duration::from_secs(120);
const PUBLIC_IP_TIMEOUT: Duration = Duration::from_secs(8);
/// Bytes received between two health checks that prove a link works.
const CARRYING_BYTES: u64 = 1024;

pub(crate) struct LinkMeta {
    pub info: DiscoveredLink,
    pub present: bool,
    pub health: LinkHealth,
    pub latency_ms: Option<u32>,
    /// Smoothed connect time, used to rank links.
    latency_avg: Option<f64>,
    pub failures: u32,
    pub down_bps: f64,
    pub up_bps: f64,
    pub peak_bps: f64,
    last_rx: u64,
    last_tx: u64,
    /// Bytes received when the last health check ran.
    probe_rx: u64,
    /// The address the internet sees for this link, and when it was read.
    public_ip: Option<String>,
    public_ip_at: Option<Instant>,
}

pub(crate) struct Link {
    pub id: String,
    pub meta: Mutex<LinkMeta>,
    pub connections: AtomicUsize,
    pub rx: AtomicU64,
    pub tx: AtomicU64,
    /// Bumped each time the link stops working.
    down: tokio::sync::watch::Sender<u64>,
}

impl Link {
    fn new(info: DiscoveredLink) -> Self {
        Self {
            id: info.id.clone(),
            meta: Mutex::new(LinkMeta {
                health: if info.connected { LinkHealth::Checking } else { LinkHealth::NotConnected },
                info,
                present: true,
                latency_ms: None,
                latency_avg: None,
                failures: 0,
                down_bps: 0.0,
                up_bps: 0.0,
                peak_bps: 0.0,
                last_rx: 0,
                last_tx: 0,
                probe_rx: 0,
                public_ip: None,
                public_ip_at: None,
            }),
            connections: AtomicUsize::new(0),
            rx: AtomicU64::new(0),
            tx: AtomicU64::new(0),
            down: tokio::sync::watch::Sender::new(0),
        }
    }

    /// Interface index and source address, if the adapter can carry traffic now.
    fn target(&self) -> Option<(u32, std::net::Ipv4Addr)> {
        let m = self.meta.lock().unwrap();
        if m.present { m.info.route() } else { None }
    }

    /// Resolves when this link stops working: unplugged, left its network,
    /// or lost its internet. Connections on it are then closed at once, so
    /// apps retry over a working link instead of hanging.
    pub async fn closed(&self) {
        let mut down = self.down.subscribe();
        let _ = down.changed().await;
    }

    fn mark_down(&self) {
        self.down.send_modify(|n| *n += 1);
    }

    /// How long to wait for this link before also trying the next one.
    fn hedge_delay(&self) -> Duration {
        let avg = self.meta.lock().unwrap().latency_avg.unwrap_or(0.0);
        Duration::from_millis((avg * 2.5) as u64).clamp(HEDGE_MIN, HEDGE_MAX)
    }

    pub fn record_success(&self, latency: Option<Duration>) {
        let mut m = self.meta.lock().unwrap();
        m.failures = 0;
        m.health = LinkHealth::Online;
        if let Some(l) = latency {
            let ms = l.as_millis().min(u32::MAX as u128) as u32;
            m.latency_ms = Some(ms);
            m.latency_avg = Some(match m.latency_avg {
                Some(avg) => avg * 0.7 + ms as f64 * 0.3,
                None => ms as f64,
            });
        }
    }

    pub fn record_failure(&self) {
        let mut m = self.meta.lock().unwrap();
        if m.health == LinkHealth::NotConnected {
            return;
        }
        m.failures += 1;
        if m.failures >= FAILURES_TO_OFFLINE || m.health == LinkHealth::Checking {
            if m.health != LinkHealth::Offline {
                self.mark_down();
            }
            m.health = LinkHealth::Offline;
            m.latency_ms = None;
            m.latency_avg = None;
        }
    }
}

/// The public address of one link, read from Cloudflare's trace page over
/// that link only.
async fn public_ip_via(route: (u32, std::net::Ipv4Addr)) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let (mut conn, mut body, _, _) =
        crate::speedtest::open_get_with_head("https://www.cloudflare.com/cdn-cgi/trace", Some(route)).await.ok()?;
    let mut buf = [0u8; 2048];
    loop {
        let text = String::from_utf8_lossy(&body);
        if let Some(line) = text.lines().find(|l| l.starts_with("ip=") && text.contains(&format!("{l}\n"))) {
            let ip = line.trim_start_matches("ip=").trim();
            return ip.parse::<std::net::IpAddr>().is_ok().then(|| ip.to_string());
        }
        if body.len() > 8192 {
            return None;
        }
        let n = conn.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&buf[..n]);
    }
}

/// Decrements a link's live connection count when a proxied connection ends.
pub(crate) struct ConnectionGuard(Option<Arc<Link>>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        if let Some(link) = &self.0 {
            link.connections.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

pub(crate) struct Pool {
    links: RwLock<Vec<Arc<Link>>>,
    disabled: RwLock<Vec<String>>,
    priorities: RwLock<HashMap<String, Priority>>,
    sticky_sites: std::sync::atomic::AtomicBool,
    sticky: Mutex<HashMap<String, (String, Instant)>>,
    round_robin: AtomicUsize,
    /// Recent name lookups: host -> (addresses, when).
    dns_cache: Mutex<HashMap<String, (Vec<std::net::IpAddr>, Instant)>>,
    pub direct_connections: AtomicUsize,
    /// Fall back to Windows' normal route when no link works. Must be off
    /// while a tunnel owns the default route, or traffic would loop into it.
    allow_direct: std::sync::atomic::AtomicBool,
}

impl Pool {
    pub fn new(disabled: Vec<String>, priorities: HashMap<String, Priority>, sticky_sites: bool) -> Self {
        Self {
            links: RwLock::new(Vec::new()),
            disabled: RwLock::new(disabled),
            priorities: RwLock::new(priorities),
            sticky_sites: sticky_sites.into(),
            sticky: Mutex::new(HashMap::new()),
            round_robin: AtomicUsize::new(0),
            dns_cache: Mutex::new(HashMap::new()),
            direct_connections: AtomicUsize::new(0),
            allow_direct: true.into(),
        }
    }

    pub fn set_link_enabled(&self, id: &str, enabled: bool) -> Vec<String> {
        let mut disabled = self.disabled.write().unwrap();
        disabled.retain(|d| d != id);
        if !enabled {
            disabled.push(id.to_string());
        }
        disabled.clone()
    }

    pub fn set_link_priority(&self, id: &str, priority: Priority) -> HashMap<String, Priority> {
        let mut priorities = self.priorities.write().unwrap();
        if priority == Priority::Normal {
            priorities.remove(id);
        } else {
            priorities.insert(id.to_string(), priority);
        }
        priorities.clone()
    }

    fn priority(&self, id: &str) -> Priority {
        self.priorities.read().unwrap().get(id).copied().unwrap_or_default()
    }

    pub fn set_sticky_sites(&self, on: bool) {
        self.sticky_sites.store(on, Ordering::Relaxed);
        if !on {
            self.sticky.lock().unwrap().clear();
        }
    }

    fn is_enabled(&self, id: &str) -> bool {
        !self.disabled.read().unwrap().iter().any(|d| d == id)
    }

    /// Re-scan adapters: add new ones, refresh changed ones, mark missing ones.
    pub fn refresh_adapters(&self) {
        let found = discover();
        let mut links = self.links.write().unwrap();
        for link in links.iter() {
            let mut m = link.meta.lock().unwrap();
            match found.iter().find(|f| f.id == link.id) {
                Some(info) => {
                    if !info.connected {
                        if m.health != LinkHealth::NotConnected {
                            link.mark_down();
                        }
                        m.health = LinkHealth::NotConnected;
                        m.latency_ms = None;
                        m.failures = 0;
                    } else if !m.present || !m.info.connected || m.info.ipv4 != info.ipv4 {
                        // Newly connected, or joined another network: check it again.
                        if m.present && m.info.connected {
                            link.mark_down();
                        }
                        m.health = LinkHealth::Checking;
                        m.latency_ms = None;
                        m.failures = 0;
                        m.public_ip = None;
                        m.public_ip_at = None;
                    }
                    m.info = info.clone();
                    m.present = true;
                }
                None => {
                    if m.present {
                        link.mark_down();
                    }
                    m.present = false;
                    m.health = LinkHealth::Offline;
                    m.latency_ms = None;
                }
            }
        }
        for info in found {
            if !links.iter().any(|l| l.id == info.id) {
                links.push(Arc::new(Link::new(info)));
            }
        }
        // Forget adapters that are gone and carry no traffic.
        links.retain(|l| {
            l.meta.lock().unwrap().present || l.connections.load(Ordering::Relaxed) > 0
        });
    }

    /// Probe every present link at the same time.
    pub async fn check_health(&self) {
        let links: Vec<Arc<Link>> = self
            .links
            .read()
            .unwrap()
            .iter()
            .filter(|l| l.target().is_some())
            .cloned()
            .collect();
        let mut tasks = Vec::new();
        for link in links {
            tasks.push(tokio::spawn(async move {
                let Some((index, ip)) = link.target() else { return };
                // Both probes at once: the first to answer settles it.
                let started = Instant::now();
                let a = connect_via(index, ip, PROBES[0], PROBE_TIMEOUT);
                let b = connect_via(index, ip, PROBES[1], PROBE_TIMEOUT);
                tokio::pin!(a, b);
                let ok = tokio::select! {
                    r = &mut a => r.is_ok() || b.await.is_ok(),
                    r = &mut b => r.is_ok() || a.await.is_ok(),
                };
                // A busy link can be too slow to answer the probe in time.
                // Data arriving on it proves it still reaches the internet.
                let rx = link.rx.load(Ordering::Relaxed);
                let received = {
                    let mut m = link.meta.lock().unwrap();
                    let received = rx.saturating_sub(m.probe_rx);
                    m.probe_rx = rx;
                    received
                };
                if ok {
                    link.record_success(Some(started.elapsed()));
                } else if received >= CARRYING_BYTES {
                    link.record_success(None);
                } else {
                    link.record_failure();
                }
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
    }

    /// Ask the internet which address it sees for each online link. Two
    /// links with the same answer share one internet source.
    pub async fn refresh_public_ips(&self) {
        let due: Vec<Arc<Link>> = self
            .links
            .read()
            .unwrap()
            .iter()
            .filter(|l| {
                let m = l.meta.lock().unwrap();
                m.health == LinkHealth::Online
                    && m.public_ip_at.is_none_or(|at| at.elapsed() >= PUBLIC_IP_EVERY)
            })
            .cloned()
            .collect();
        let mut tasks = Vec::new();
        for link in due {
            tasks.push(tokio::spawn(async move {
                let Some(route) = link.target() else { return };
                let ip = tokio::time::timeout(PUBLIC_IP_TIMEOUT, public_ip_via(route)).await.ok().flatten();
                let mut m = link.meta.lock().unwrap();
                m.public_ip_at = Some(Instant::now());
                if ip.is_some() {
                    m.public_ip = ip;
                }
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
    }

    /// Update per-link speeds. Call once per `elapsed`.
    pub fn update_rates(&self, elapsed: Duration) {
        let secs = elapsed.as_secs_f64().max(0.001);
        for link in self.links.read().unwrap().iter() {
            let rx = link.rx.load(Ordering::Relaxed);
            let tx = link.tx.load(Ordering::Relaxed);
            let mut m = link.meta.lock().unwrap();
            let down = (rx - m.last_rx) as f64 / secs;
            let up = (tx - m.last_tx) as f64 / secs;
            m.last_rx = rx;
            m.last_tx = tx;
            m.down_bps = m.down_bps * 0.4 + down * 0.6;
            m.up_bps = m.up_bps * 0.4 + up * 0.6;
            m.peak_bps = (m.peak_bps * 0.998).max(m.down_bps);
        }
    }

    pub fn snapshot(&self) -> Vec<LinkSnapshot> {
        let mut links = self.snapshot_links();
        // Mark links that reach the internet from the same address.
        for i in 0..links.len() {
            let Some(ip) = links[i].public_ip.clone() else { continue };
            links[i].shared_with = links
                .iter()
                .enumerate()
                .find(|(j, other)| *j != i && other.connected && other.public_ip.as_deref() == Some(ip.as_str()))
                .map(|(_, other)| other.ssid.clone().unwrap_or_else(|| other.name.clone()));
        }
        links
    }

    fn snapshot_links(&self) -> Vec<LinkSnapshot> {
        self.links
            .read()
            .unwrap()
            .iter()
            .map(|l| {
                let m = l.meta.lock().unwrap();
                LinkSnapshot {
                    id: l.id.clone(),
                    name: m.info.name.clone(),
                    description: m.info.description.clone(),
                    kind: m.info.kind,
                    ipv4: m.info.ipv4,
                    gateway: m.info.gateway,
                    connected: m.present && m.info.connected,
                    ssid: m.info.wifi.as_ref().map(|w| w.ssid.clone()),
                    signal: m.info.wifi.as_ref().map(|w| w.signal),
                    present: m.present,
                    health: m.health,
                    latency_ms: m.latency_ms,
                    enabled: self.is_enabled(&l.id),
                    priority: self.priority(&l.id),
                    down_bps: m.down_bps,
                    up_bps: m.up_bps,
                    connections: l.connections.load(Ordering::Relaxed),
                    total_down: l.rx.load(Ordering::Relaxed),
                    total_up: l.tx.load(Ordering::Relaxed),
                    public_ip: if m.present && m.info.connected { m.public_ip.clone() } else { None },
                    shared_with: None,
                }
            })
            .collect()
    }

    /// Connected links a speed test can run over, limited to `only` when
    /// given. The usage switch does not matter: a test may check a link the
    /// user has switched off.
    pub fn test_routes(&self, only: Option<&[String]>) -> Vec<crate::speedtest::Route> {
        self.links
            .read()
            .unwrap()
            .iter()
            .filter(|l| only.is_none_or(|ids| ids.iter().any(|id| *id == l.id)))
            .filter_map(|l| {
                let (index, ip) = l.target()?;
                let m = l.meta.lock().unwrap();
                let name = match &m.info.wifi {
                    Some(w) => w.ssid.clone(),
                    None => m.info.name.clone(),
                };
                Some((l.id.clone(), name, m.info.kind, index, ip))
            })
            .collect()
    }

    pub fn set_allow_direct(&self, on: bool) {
        self.allow_direct.store(on, Ordering::Relaxed);
    }

    /// Addresses for `host`. Windows is asked first; if it has not answered
    /// within a moment (it can hang for seconds when an adapter has just
    /// died), the question also goes out over every working link.
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        use std::net::IpAddr;
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        let cached = self
            .dns_cache
            .lock()
            .unwrap()
            .get(host)
            .filter(|(_, at)| at.elapsed() < DNS_TTL)
            .map(|(ips, _)| ips.clone());
        let ips = match cached {
            Some(ips) => ips,
            None => {
                let system = async {
                    tokio::net::lookup_host((host, port)).await.map(|found| found.map(|a| a.ip()).collect::<Vec<IpAddr>>())
                };
                let own = async {
                    tokio::time::sleep(DNS_HEDGE).await;
                    self.lookup_over_links(host).await
                };
                tokio::pin!(system, own);
                let ips = tokio::select! {
                    found = &mut system => match found {
                        Ok(ips) if !ips.is_empty() => ips,
                        _ => own.await,
                    },
                    mine = &mut own => if mine.is_empty() { system.await? } else { mine },
                };
                if ips.is_empty() {
                    return Err(io::Error::new(io::ErrorKind::NotFound, format!("could not find {host}")));
                }
                let mut cache = self.dns_cache.lock().unwrap();
                cache.retain(|_, (_, at)| at.elapsed() < DNS_TTL);
                cache.insert(host.to_string(), (ips.clone(), Instant::now()));
                ips
            }
        };
        Ok(ips.into_iter().map(|ip| SocketAddr::new(ip, port)).collect())
    }

    /// Ask public resolvers over every working link at once; first answer wins.
    async fn lookup_over_links(&self, host: &str) -> Vec<std::net::IpAddr> {
        let mut asks = tokio::task::JoinSet::new();
        for (_guard, _link, index, ip) in self.dns_routes() {
            for server in crate::dns::SERVERS {
                let host = host.to_string();
                asks.spawn(async move { crate::dns::query((index, ip), server, &host).await });
            }
        }
        while let Some(done) = asks.join_next().await {
            if let Ok(Ok(found)) = done {
                return found.into_iter().map(std::net::IpAddr::V4).collect();
            }
        }
        Vec::new()
    }

    /// Links to send a name lookup over: every working link (at most three),
    /// leaving backup links out while others work.
    pub fn dns_routes(&self) -> Vec<(ConnectionGuard, Arc<Link>, u32, std::net::Ipv4Addr)> {
        let ranked = self.ranked("");
        let any_good = ranked.iter().any(|(_, last_resort)| !last_resort);
        ranked
            .into_iter()
            .filter(|(_, last_resort)| !last_resort || !any_good)
            .filter_map(|(l, _)| {
                let (index, ip) = l.target()?;
                l.connections.fetch_add(1, Ordering::Relaxed);
                Some((ConnectionGuard(Some(l.clone())), l, index, ip))
            })
            .take(3)
            .collect()
    }

    /// The best link for a new UDP flow, counted as one open connection
    /// until the returned guard drops.
    pub fn udp_route(&self, site: &str) -> Option<(ConnectionGuard, Arc<Link>, u32, std::net::Ipv4Addr)> {
        self.candidates(site).into_iter().find_map(|l| {
            let (index, ip) = l.target()?;
            l.connections.fetch_add(1, Ordering::Relaxed);
            Some((ConnectionGuard(Some(l.clone())), l, index, ip))
        })
    }

    /// Switched-on, connected links to bond: (id, interface index, address).
    pub fn bond_routes(&self) -> Vec<(String, u32, std::net::Ipv4Addr)> {
        self.links
            .read()
            .unwrap()
            .iter()
            .filter(|l| self.is_enabled(&l.id))
            .filter_map(|l| {
                let (index, ip) = l.target()?;
                Some((l.id.clone(), index, ip))
            })
            .collect()
    }

    /// Count tunnel traffic toward a link's speed display.
    pub fn add_traffic(&self, id: &str, tx: u64, rx: u64) {
        if let Some(l) = self.links.read().unwrap().iter().find(|l| l.id == id) {
            l.tx.fetch_add(tx, Ordering::Relaxed);
            l.rx.fetch_add(rx, Ordering::Relaxed);
        }
    }

    /// Links to try for a new connection, best first.
    ///
    /// Healthy links are ranked by live connections relative to how fast each
    /// link has proven to be, so a faster link gets more of the traffic. If no
    /// link is known to be healthy, every enabled link is tried anyway.
    fn candidates(&self, site: &str) -> Vec<Arc<Link>> {
        self.ranked(site).into_iter().map(|(link, _)| link).collect()
    }

    /// Links best first, each flagged when it is a last resort (a backup
    /// link while others work, or a link that is not online).
    fn ranked(&self, site: &str) -> Vec<(Arc<Link>, bool)> {
        let links = self.links.read().unwrap();
        let usable: Vec<&Arc<Link>> = links
            .iter()
            .filter(|l| self.is_enabled(&l.id) && l.target().is_some())
            .collect();
        let rotate = self.round_robin.fetch_add(1, Ordering::Relaxed);
        // Proven speed of each link, with slow answers counted against it so
        // connections do not stall on a poor link.
        let speeds: Vec<f64> = usable
            .iter()
            .map(|l| {
                let m = l.meta.lock().unwrap();
                let quality = m.latency_avg.map_or(1.0, |avg| (GOOD_LATENCY_MS / avg).clamp(0.1, 1.0));
                m.peak_bps.max(MIN_WEIGHT) * quality
            })
            .collect();
        let fastest = speeds.iter().copied().fold(MIN_WEIGHT * 0.1, f64::max);
        let priorities: Vec<Priority> = usable.iter().map(|l| self.priority(&l.id)).collect();
        // Backup links carry traffic only while no other link is online.
        let others_online = usable.iter().zip(&priorities).any(|(l, p)| {
            *p != Priority::Backup && l.meta.lock().unwrap().health == LinkHealth::Online
        });
        let main_online = usable.iter().zip(&priorities).any(|(l, p)| {
            *p == Priority::Main && l.meta.lock().unwrap().health == LinkHealth::Online
        });
        let held_back: Vec<String> = usable
            .iter()
            .zip(&priorities)
            .filter(|(_, p)| others_online && **p == Priority::Backup)
            .map(|(l, _)| l.id.clone())
            .collect();
        let mut scored: Vec<(f64, usize, Arc<Link>)> = usable
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let m = l.meta.lock().unwrap();
                // Speed relative to the fastest link, never below a quarter.
                let weight = if main_online {
                    // The user picked a main link: split by that choice alone,
                    // about three new connections on Main for each one elsewhere.
                    priorities[i].share()
                } else {
                    (speeds[i] / fastest).max(0.25)
                };
                let conns = l.connections.load(Ordering::Relaxed) as f64;
                // A link that is busy right now takes fewer new connections,
                // so a download on one link pushes other traffic to the rest.
                let busy = ((m.down_bps + m.up_bps) / m.peak_bps.max(MIN_WEIGHT)).min(1.0);
                // A main link running at full speed hands the overflow to the
                // others even more readily.
                let spill = if main_online { 4.0 } else { 2.0 };
                let mut score = (conns + 1.0) / weight * (1.0 + spill * busy);
                if held_back.contains(&l.id) {
                    score += 1e9; // only when the others fail
                }
                if m.health != LinkHealth::Online {
                    score += 1e12; // only as a last resort
                }
                let order = (i + usable.len() - rotate % usable.len().max(1)) % usable.len().max(1);
                (score, order, Arc::clone(l))
            })
            .collect();
        scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
        let mut ordered: Vec<Arc<Link>> = scored.into_iter().map(|s| s.2).collect();

        if self.sticky_sites.load(Ordering::Relaxed) {
            let mut sticky = self.sticky.lock().unwrap();
            sticky.retain(|_, (_, at)| at.elapsed() < STICKY_TTL);
            if let Some((id, at)) = sticky.get_mut(site) {
                if let Some(pos) = ordered.iter().position(|l| {
                    l.id == *id
                        && !held_back.contains(&l.id)
                        && l.meta.lock().unwrap().health == LinkHealth::Online
                }) {
                    *at = Instant::now();
                    let link = ordered.remove(pos);
                    ordered.insert(0, link);
                }
            }
        }
        ordered
            .into_iter()
            .map(|l| {
                let last_resort = held_back.contains(&l.id) || l.meta.lock().unwrap().health != LinkHealth::Online;
                (l, last_resort)
            })
            .collect()
    }

    fn remember_site(&self, site: &str, link: &Link) {
        if self.sticky_sites.load(Ordering::Relaxed) {
            self.sticky
                .lock()
                .unwrap()
                .insert(site.to_string(), (link.id.clone(), Instant::now()));
        }
    }

    /// Open a connection to `host:port` through the best available link,
    /// falling over to the next link if one fails.
    pub async fn dial(&self, host: &str, port: u16) -> io::Result<(TcpStream, ConnectionGuard, Option<Arc<Link>>)> {
        let lookup_started = Instant::now();
        let addrs: Vec<SocketAddr> = match self.resolve(host, port).await {
            Ok(addrs) => addrs,
            Err(e) => {
                log::warn!("name lookup for {host} failed after {} ms: {e}", lookup_started.elapsed().as_millis());
                return Err(e);
            }
        };
        if lookup_started.elapsed() > Duration::from_secs(1) {
            log::warn!("name lookup for {host} took {} ms", lookup_started.elapsed().as_millis());
        }
        let v4: Vec<SocketAddrV4> = addrs
            .iter()
            .filter_map(|a| match a {
                SocketAddr::V4(v4) => Some(*v4),
                _ => None,
            })
            .take(2)
            .collect();

        if !v4.is_empty() {
            // Try the best link first. If it has not connected after a short
            // wait, start the next link as well and keep whichever connects
            // first, so a link that just died costs a fraction of a second
            // instead of a full timeout.
            let ranked = self.ranked(host);
            let mut attempts = tokio::task::JoinSet::new();
            let mut next = 0usize;
            let mut hedging = false;
            let mut hedge_after = HEDGE_MIN;
            let mut last_err = None;
            loop {
                {
                    while next < ranked.len() {
                        let (link, last_resort) = &ranked[next];
                        // A backup or offline link is tried only after a real
                        // failure, never just because another link is slow.
                        if hedging && *last_resort {
                            break;
                        }
                        next += 1;
                        let Some((index, ip)) = link.target() else { continue };
                        hedge_after = link.hedge_delay();
                        let link = link.clone();
                        let dests = v4.clone();
                        // Count the connection while it is still opening. Apps
                        // open many at the same moment; without this they would
                        // all pick the same link before any had connected.
                        link.connections.fetch_add(1, Ordering::Relaxed);
                        let reserved = ConnectionGuard(Some(link.clone()));
                        attempts.spawn(async move {
                            let mut failed = None;
                            for dest in dests {
                                let started = Instant::now();
                                match connect_via(index, ip, dest, CONNECT_TIMEOUT).await {
                                    Ok(stream) => return Ok((stream, reserved, link, started.elapsed())),
                                    Err(e) => {
                                        let refused = e.kind() == io::ErrorKind::ConnectionRefused;
                                        failed = Some(e);
                                        if refused {
                                            break;
                                        }
                                    }
                                }
                            }
                            Err((link, failed.unwrap_or_else(|| io::Error::other("no address to connect to"))))
                        });
                        break;
                    }
                }
                if attempts.is_empty() {
                    break;
                }
                let can_hedge = next < ranked.len() && !ranked[next].1;
                tokio::select! {
                    joined = attempts.join_next() => match joined {
                        Some(Ok(Ok((stream, guard, link, took)))) => {
                            link.record_success(Some(took));
                            self.remember_site(host, &link);
                            return Ok((stream, guard, Some(link)));
                        }
                        Some(Ok(Err((link, e)))) => {
                            // The site itself refused: another link will not help.
                            if e.kind() == io::ErrorKind::ConnectionRefused {
                                return Err(e);
                            }
                            // One site failing to connect says nothing about
                            // the link; only the health check may call a link
                            // dead, because that closes everything on it.
                            let _ = link;
                            last_err = Some(e);
                            hedging = false;
                        }
                        Some(Err(_)) => hedging = false,
                        None => break,
                    },
                    _ = tokio::time::sleep(hedge_after), if can_hedge => hedging = true,
                }
            }
            if let Some(e) = last_err {
                log::warn!("no link could connect to {host}:{port} ({:?}) after {} ms: {e}", v4, lookup_started.elapsed().as_millis());
            }
        }

        if !self.allow_direct.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "no link could reach the site"));
        }
        // No usable link (or IPv6-only site): use Windows' normal route.
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addrs[..]))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))??;
        stream.set_nodelay(true).ok();
        self.direct_connections.fetch_add(1, Ordering::Relaxed);
        Ok((stream, ConnectionGuard(None), None))
    }
}
