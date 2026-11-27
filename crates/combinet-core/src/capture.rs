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
        }
    }
}
