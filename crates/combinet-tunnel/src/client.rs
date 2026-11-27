//! Bonding client: reads packets from the local adapter, spreads them over
//! every link to the relay, and writes the relay's replies back in order.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

use crate::bind::{LinkBind, udp_via};
use crate::device::AsyncDevice;
use crate::proto::{Key, Output, PathStats, Session};

/// One link to the relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BondPath {
    /// Stable link id (the adapter id); also the path id in stats.
    pub id: String,
    pub bind: LinkBind,
    pub server: SocketAddr,
}

/// Called with (link id, bytes sent, bytes received) as frames move.
pub type TrafficHook = Arc<dyn Fn(&str, u64, u64) + Send + Sync>;

struct PathSocket {
    path: BondPath,
    socket: Arc<UdpSocket>,
    task: JoinHandle<()>,
}

struct Inner {
    session: Mutex<Session<String>>,
    sockets: Mutex<HashMap<String, PathSocket>>,
    tun: Arc<AsyncDevice>,
    on_traffic: Option<TrafficHook>,
}

impl Inner {
    fn send(&self, path: &str, frame: &[u8]) {
        let socket = self.sockets.lock().unwrap().get(path).map(|p| p.socket.clone());
        if let Some(socket) = socket {
            // UDP: when the socket buffer is full, dropping is the right call.
            if socket.try_send(frame).is_ok() {
                if let Some(hook) = &self.on_traffic {
                    hook(path, frame.len() as u64, 0);
                }
            }
        }
    }

    async fn apply(&self, out: Output<String>) {
        for (path, frame) in out.send {
            self.send(&path, &frame);
        }
        for packet in out.deliver {
            let _ = self.tun.send(&packet).await;
        }
    }
}

pub struct BondClient {
    inner: Arc<Inner>,
    tasks: Vec<JoinHandle<()>>,
}

impl BondClient {
    /// Start the tunnel loop. Must be called inside a Tokio runtime.
    pub fn start(key: &Key, tun: Arc<AsyncDevice>, on_traffic: Option<TrafficHook>) -> Self {
        let inner = Arc::new(Inner {
            session: Mutex::new(Session::new(key, false)),
            sockets: Mutex::new(HashMap::new()),
            tun,
            on_traffic,
        });

        // Local adapter -> links.
        let reader = inner.clone();
        let read_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            loop {
                let n = match reader.tun.recv(&mut buf).await {
                    Ok(n) => n,
                    Err(e) => {
                        log::warn!("tunnel read failed: {e}");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                // Only IPv4 is carried; the relay routes IPv4.
                if n == 0 || buf[0] >> 4 != 4 {
                    continue;
                }
                let sealed = reader.session.lock().unwrap().send_packet(&buf[..n], Instant::now());
                if let Some((path, frame)) = sealed {
                    reader.send(&path, &frame);
                }
            }
        });

        // Probes and reorder timeouts.
        let ticker = inner.clone();
        let tick_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(20));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let out = ticker.session.lock().unwrap().poll(Instant::now());
                ticker.apply(out).await;
            }
        });

        Self { inner, tasks: vec![read_task, tick_task] }
    }

    /// Make the set of links match `paths`: open sockets for new links and
    /// close sockets for links that went away.
    pub fn set_paths(&self, paths: &[BondPath]) {
        let now = Instant::now();
        let mut sockets = self.inner.sockets.lock().unwrap();
        let mut session = self.inner.session.lock().unwrap();

        let gone: Vec<String> = sockets
            .iter()
            .filter(|(id, s)| !paths.iter().any(|p| &p.id == *id && *p == s.path))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            if let Some(s) = sockets.remove(&id) {
                s.task.abort();
            }
            session.remove_path(&id);
        }

        for path in paths {
            if sockets.contains_key(&path.id) {
                continue;
            }
            let socket = match udp_via(&path.bind, path.server) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    log::warn!("cannot open link {} to the relay: {e}", path.id);
                    continue;
                }
            };
            session.add_path(path.id.clone(), now);
            let inner = self.inner.clone();
            let id = path.id.clone();
            let sock = socket.clone();
            let task = tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                loop {
                    let n = match sock.recv(&mut buf).await {
                        Ok(n) => n,
                        Err(_) => {
                            // e.g. ICMP port unreachable while the relay is down
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                    };
                    if let Some(hook) = &inner.on_traffic {
                        hook(&id, 0, n as u64);
                    }
                    let out = inner.session.lock().unwrap().receive(id.clone(), &buf[..n], Instant::now());
                    inner.apply(out).await;
                }
            });
            sockets.insert(path.id.clone(), PathSocket { path: path.clone(), socket, task });
        }
    }

    pub fn stats(&self) -> Vec<PathStats<String>> {
        self.inner.session.lock().unwrap().stats(Instant::now())
    }

    /// True when at least one link has heard from the relay recently.
    pub fn connected(&self) -> bool {
        self.inner.session.lock().unwrap().any_alive(Instant::now())
    }
}

impl Drop for BondClient {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
        for (_, s) in self.inner.sockets.lock().unwrap().drain() {
            s.task.abort();
        }
    }
}
