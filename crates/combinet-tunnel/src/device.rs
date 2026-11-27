//! The virtual network adapter (Wintun on Windows, /dev/net/tun on Linux).

use std::io;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub use tun_rs::AsyncDevice;

/// Packet size the tunnel carries. Leaves room for frame overhead and the
/// outer IP/UDP headers inside a 1500-byte link.
pub const TUNNEL_MTU: u16 = 1400;

#[derive(Clone, Debug)]
pub struct TunConfig {
    pub name: String,
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub mtu: u16,
    /// Path to wintun.dll (Windows only).
    pub wintun_file: Option<String>,
}

/// Create and bring up the adapter. Needs administrator / root rights.
pub fn create(config: &TunConfig) -> io::Result<Arc<AsyncDevice>> {
    #[allow(unused_mut)]
    let mut builder = tun_rs::DeviceBuilder::new()
        .name(config.name.clone())
        .ipv4(config.address, config.prefix, None)
        .mtu(config.mtu);
    #[cfg(windows)]
    {
        builder = builder.description("Combinet tunnel").metric(5);
        if let Some(path) = &config.wintun_file {
            builder = builder.wintun_file(path.clone());
        }
    }
    Ok(Arc::new(builder.build_async()?))
}

/// Wraps the adapter as a byte stream where each read is one packet and each
/// write sends one packet, which is what `ipstack` expects.
pub struct PacketStream {
    rx: mpsc::Receiver<Vec<u8>>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    tasks: [JoinHandle<()>; 2],
}

impl PacketStream {
    pub fn new(dev: Arc<AsyncDevice>, mtu: u16) -> Self {
        let (in_tx, in_rx) = mpsc::channel::<Vec<u8>>(1024);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let reader = dev.clone();
        let read_task = tokio::spawn(async move {
            let mut buf = vec![0u8; mtu as usize + 64];
            loop {
                match reader.recv(&mut buf).await {
                    Ok(0) => continue,
                    Ok(n) => {
                        if in_tx.send(buf[..n].to_vec()).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        log::warn!("tunnel read failed: {e}");
                        break;
                    }
                }
            }
        });
        let write_task = tokio::spawn(async move {
            while let Some(packet) = out_rx.recv().await {
                if let Err(e) = dev.send(&packet).await {
                    log::debug!("tunnel write failed: {e}");
                }
            }
        });
        Self { rx: in_rx, tx: out_tx, tasks: [read_task, write_task] }
    }
}

impl Drop for PacketStream {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl AsyncRead for PacketStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(packet)) => {
                let n = packet.len().min(buf.remaining());
                buf.put_slice(&packet[..n]);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(None) => Poll::Ready(Ok(())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncWrite for PacketStream {
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.tx
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tunnel closed"))?;
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
