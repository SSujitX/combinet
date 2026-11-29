//! "Every app" mode: the virtual adapter hands us every app's packets; a
//! user-space TCP/IP stack turns them back into connections, and each one goes
//! out through the best link, exactly like the proxy does.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use combinet_tunnel::{AsyncDevice, LinkBind, PacketStream, TUNNEL_MTU, bind::udp_via};
use ipstack::{IpStack, IpStackConfig, IpStackStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::pool::Pool;
use crate::proxy::relay;

const UDP_IDLE: Duration = Duration::from_secs(120);
const DNS_IDLE: Duration = Duration::from_secs(15);

pub(crate) async fn run(device: Arc<AsyncDevice>, pool: Arc<Pool>) {
    let mut config = IpStackConfig::default();
    if let Err(e) = config.mtu(TUNNEL_MTU) {
        log::error!("bad tunnel MTU: {e}");
        return;
    }
    config.udp_timeout(UDP_IDLE);
    let mut stack = IpStack::new(config, PacketStream::new(device, TUNNEL_MTU));
    loop {
        match stack.accept().await {
            Ok(IpStackStream::Tcp(tcp)) => {
                let pool = pool.clone();
                tokio::spawn(async move {
                    let dst = tcp.peer_addr();
                    if !dst.is_ipv4() {
                        return;
                    }
                    match pool.dial(&dst.ip().to_string(), dst.port()).await {
                        Ok((upstream, guard, link)) => {
                            relay(tcp, upstream, link, Vec::new()).await;
                            drop(guard);
                        }
                        Err(e) => log::debug!("tcp {dst}: {e}"),
                    }
                });
            }
            Ok(IpStackStream::Udp(udp)) => {
                let pool = pool.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_udp(udp, &pool).await {
                        log::debug!("udp: {e}");
                    }
                });
            }
            Ok(_) => {} // ICMP and other protocols are not carried
            Err(_) => break,
        }
    }
}

async fn handle_udp(mut app: ipstack::IpStackUdpStream, pool: &Pool) -> std::io::Result<()> {
    let dst = app.peer_addr();
    if !dst.is_ipv4() {
        return Ok(());
    }
    if dst.port() == 53 {
        return handle_dns(app, dst, pool).await;
    }
    let Some((_guard, link, index, ip)) = pool.udp_route(&dst.ip().to_string()) else {
        return Ok(());
    };
    let sock = udp_via(&LinkBind::Interface { index, ip }, dst)?;
    let mut from_app = vec![0u8; 65536];
    let mut from_net = vec![0u8; 65536];
    loop {
        tokio::select! {
            r = app.read(&mut from_app) => {
                let n = r?;
                if n == 0 { return Ok(()); }
                sock.send(&from_app[..n]).await?;
                link.tx.fetch_add(n as u64, Ordering::Relaxed);
            }
            r = sock.recv(&mut from_net) => {
                let n = r?;
                app.write_all(&from_net[..n]).await?;
                link.rx.fetch_add(n as u64, Ordering::Relaxed);
            }
            _ = tokio::time::sleep(UDP_IDLE) => return Ok(()),
            _ = link.closed() => return Ok(()),
        }
    }
}

/// Stops the reply readers when a lookup flow ends.
struct Readers(Vec<tokio::task::JoinHandle<()>>);

impl Drop for Readers {
    fn drop(&mut self) {
        for reader in &self.0 {
            reader.abort();
        }
    }
}

/// Name lookups go out over every working link at once and the first reply
/// wins, so a lookup never waits on a link that has just died. Lookups are a
/// few hundred bytes, so the extra traffic is negligible.
async fn handle_dns(mut app: ipstack::IpStackUdpStream, dst: std::net::SocketAddr, pool: &Pool) -> std::io::Result<()> {
    let (replies_tx, mut replies) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    let mut socks = Vec::new();
    let mut readers = Readers(Vec::new());
    for (guard, link, index, ip) in pool.dns_routes() {
        let Ok(sock) = udp_via(&LinkBind::Interface { index, ip }, dst) else { continue };
        let sock = Arc::new(sock);
        let (reader, tx, counted) = (sock.clone(), replies_tx.clone(), link.clone());
        readers.0.push(tokio::spawn(async move {
            let _guard = guard;
            let mut buf = vec![0u8; 4096];
            while let Ok(n) = reader.recv(&mut buf).await {
                counted.rx.fetch_add(n as u64, Ordering::Relaxed);
                if tx.send(buf[..n].to_vec()).await.is_err() {
                    break;
                }
            }
        }));
        socks.push((sock, link));
    }
    drop(replies_tx);
    if socks.is_empty() {
        return Ok(());
    }
    let mut from_app = vec![0u8; 4096];
    loop {
        tokio::select! {
            r = app.read(&mut from_app) => {
                let n = r?;
                if n == 0 { return Ok(()); }
                for (sock, link) in &socks {
                    if sock.send(&from_app[..n]).await.is_ok() {
                        link.tx.fetch_add(n as u64, Ordering::Relaxed);
                    }
                }
            }
            Some(reply) = replies.recv() => app.write_all(&reply).await?,
            _ = tokio::time::sleep(DNS_IDLE) => return Ok(()),
        }
    }
}
