//! Relay server: receives packets from a client over all of its links, puts
//! them back in order, and sends them to the internet through the kernel's
//! NAT. Replies go back over every live link.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use crate::device::{self, AsyncDevice, TUNNEL_MTU, TunConfig};
use crate::proto::{Key, Output, Session};

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    pub key: Key,
    pub tun_name: String,
    /// The relay's address inside the tunnel (the client uses .2).
    pub address: Ipv4Addr,
    pub prefix: u8,
    /// Set up IP forwarding and NAT with sysctl/iptables (Linux).
    pub nat: bool,
}

impl ServerConfig {
    pub fn new(listen: SocketAddr, key: Key) -> Self {
        Self {
            listen,
            key,
            tun_name: "combinet0".into(),
            address: Ipv4Addr::new(10, 77, 0, 1),
            prefix: 24,
            nat: true,
        }
    }
}

struct State {
    session: Mutex<Session<SocketAddr>>,
    socket: UdpSocket,
    tun: Arc<AsyncDevice>,
}

impl State {
    async fn apply(&self, out: Output<SocketAddr>) {
        for (peer, frame) in out.send {
            let _ = self.socket.try_send_to(&frame, peer);
        }
        for packet in out.deliver {
            let _ = self.tun.send(&packet).await;
        }
    }
}

pub async fn run(config: ServerConfig) -> io::Result<()> {
    let socket = UdpSocket::bind(config.listen).await?;
    let tun = device::create(&TunConfig {
        name: config.tun_name.clone(),
        address: config.address,
        prefix: config.prefix,
        mtu: TUNNEL_MTU,
        wintun_file: None,
    })?;
    if config.nat {
        setup_nat(&config)?;
    }
    log::info!(
        "relay listening on udp {} · tunnel {} {}/{}",
        config.listen,
        config.tun_name,
        config.address,
        config.prefix
    );

    let state = Arc::new(State { session: Mutex::new(Session::new(&config.key, true)), socket, tun });

    let from_tun = state.clone();
    let tun_task = tokio::spawn(async move {
        let mut buf = vec![0u8; 65536];
        loop {
            let n = match from_tun.tun.recv(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    log::warn!("tunnel read failed: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            if n == 0 || buf[0] >> 4 != 4 {
                continue;
            }
            let sealed = from_tun.session.lock().unwrap().send_packet(&buf[..n], Instant::now());
            if let Some((peer, frame)) = sealed {
                let _ = from_tun.socket.try_send_to(&frame, peer);
            }
        }
    });

    let ticker = state.clone();
    let tick_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(20));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_log = Instant::now();
        loop {
            interval.tick().await;
            let now = Instant::now();
            let out = ticker.session.lock().unwrap().poll(now);
            ticker.apply(out).await;
            if now.duration_since(last_log) >= Duration::from_secs(10) {
                last_log = now;
                for p in ticker.session.lock().unwrap().stats(now) {
                    log::info!(
                        "path {} {} rtt {:?} share {:.1} Mbit/s sent {} received {}",
                        p.id,
                        if p.alive { "up" } else { "down" },
                        p.rtt.map(|r| r.as_millis()),
                        p.weight * 8.0 / 1e6,
                        p.tx_bytes,
                        p.rx_bytes
                    );
                }
            }
        }
    });

    let mut buf = vec![0u8; 65536];
    let result = loop {
        let (n, peer) = match state.socket.recv_from(&mut buf).await {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
            Err(e) => break Err(e),
        };
        let out = state.session.lock().unwrap().receive(peer, &buf[..n], Instant::now());
        state.apply(out).await;
    };
    tun_task.abort();
    tick_task.abort();
    result
}

#[cfg(target_os = "linux")]
fn setup_nat(config: &ServerConfig) -> io::Result<()> {
    use std::process::Command;

    fn run(cmd: &str, args: &[&str]) -> io::Result<bool> {
        Ok(Command::new(cmd).args(args).status()?.success())
    }
    fn ensure(table: &str, rule: &[&str]) -> io::Result<()> {
        let mut check = vec!["-t", table, "-C"];
        check.extend_from_slice(rule);
        if !run("iptables", &check)? {
            let mut add = vec!["-t", table, "-A"];
            add.extend_from_slice(rule);
            if !run("iptables", &add)? {
                return Err(io::Error::other(format!("iptables {:?} failed", add)));
            }
        }
        Ok(())
    }

    const FORWARD: &str = "/proc/sys/net/ipv4/ip_forward";
    if std::fs::read_to_string(FORWARD).map(|v| v.trim() != "1").unwrap_or(true) {
        // Containers mount /proc/sys read-only; there, set it with --sysctl.
        std::fs::write(FORWARD, "1").map_err(|e| {
            io::Error::other(format!("could not enable IP forwarding ({e}); run: sysctl -w net.ipv4.ip_forward=1"))
        })?;
    }
    let route = Command::new("ip").args(["-4", "route", "show", "default"]).output()?;
    let route = String::from_utf8_lossy(&route.stdout);
    let wan = route
        .split_whitespace()
        .skip_while(|w| *w != "dev")
        .nth(1)
        .ok_or_else(|| io::Error::other("no default route found for NAT"))?
        .to_string();
    let subnet = format!("{}/{}", config.address, config.prefix);
    let tun = config.tun_name.as_str();
    ensure("nat", &["POSTROUTING", "-s", &subnet, "-o", &wan, "-j", "MASQUERADE"])?;
    ensure("filter", &["FORWARD", "-i", tun, "-j", "ACCEPT"])?;
    ensure("filter", &["FORWARD", "-o", tun, "-m", "state", "--state", "RELATED,ESTABLISHED", "-j", "ACCEPT"])?;
    ensure(
        "mangle",
        &["FORWARD", "-p", "tcp", "--tcp-flags", "SYN,RST", "SYN", "-j", "TCPMSS", "--clamp-mss-to-pmtu"],
    )?;
    log::info!("NAT enabled: {subnet} -> {wan}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn setup_nat(_config: &ServerConfig) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "the relay's NAT setup needs Linux"))
}
