//! Local proxy on 127.0.0.1 that speaks both HTTP (CONNECT and plain) and
//! SOCKS5 on the same port. Every new connection is sent out through one of
//! the combined internet links.

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::pool::{Link, Pool};

const MAX_HEADER: usize = 64 * 1024;
const BUF: usize = 64 * 1024;

pub(crate) async fn serve(listener: TcpListener, pool: Arc<Pool>) {
    loop {
        match listener.accept().await {
            Ok((client, _)) => {
                client.set_nodelay(true).ok();
                let pool = pool.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle(client, pool).await {
                        log::debug!("connection ended: {e}");
                    }
                });
            }
            Err(e) => {
                log::warn!("accept failed: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
}

async fn handle(client: TcpStream, pool: Arc<Pool>) -> io::Result<()> {
    let mut first = [0u8; 1];
    client.peek(&mut first).await?;
    if first[0] == 0x05 {
        socks5(client, pool).await
    } else {
        http(client, pool).await
    }
}

// ---------------------------------------------------------------- SOCKS5

async fn socks5(mut client: TcpStream, pool: Arc<Pool>) -> io::Result<()> {
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&0x00) {
        client.write_all(&[0x05, 0xFF]).await?;
        return Ok(());
    }
    client.write_all(&[0x05, 0x00]).await?;

    let mut req = [0u8; 4];
    client.read_exact(&mut req).await?;
    let host = match req[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            client.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len).await?;
            let mut name = vec![0u8; len[0] as usize];
            client.read_exact(&mut name).await?;
            String::from_utf8_lossy(&name).into_owned()
        }
        0x04 => {
            let mut ip = [0u8; 16];
            client.read_exact(&mut ip).await?;
            std::net::Ipv6Addr::from(ip).to_string()
        }
        _ => {
            reply_socks(&mut client, 0x08).await?;
            return Ok(());
        }
    };
    let mut port = [0u8; 2];
    client.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);

    if req[1] != 0x01 {
        // Only CONNECT; UDP is not combined.
        reply_socks(&mut client, 0x07).await?;
        return Ok(());
    }

    match pool.dial(&host, port).await {
        Ok((upstream, guard, link)) => {
            reply_socks(&mut client, 0x00).await?;
            relay(client, upstream, link, Vec::new()).await;
            drop(guard);
            Ok(())
        }
        Err(e) => {
            let code = match e.kind() {
                io::ErrorKind::ConnectionRefused => 0x05,
                io::ErrorKind::TimedOut => 0x04,
                _ => 0x04,
            };
            reply_socks(&mut client, code).await?;
            Err(e)
        }
    }
}

async fn reply_socks(client: &mut TcpStream, code: u8) -> io::Result<()> {
    client
        .write_all(&[0x05, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await
}

// ---------------------------------------------------------------- HTTP

async fn http(mut client: TcpStream, pool: Arc<Pool>) -> io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let header_end = loop {
        let mut chunk = [0u8; 4096];
        let n = client.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > MAX_HEADER {
            return respond(&mut client, "431 Request Header Fields Too Large").await;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let rest = buf[header_end..].to_vec();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let (method, target, version) = match (parts.next(), parts.next(), parts.next()) {
        (Some(m), Some(t), Some(v)) => (m.to_string(), t.to_string(), v.to_string()),
        _ => return respond(&mut client, "400 Bad Request").await,
    };

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = split_host_port(&target, 443) else {
            return respond(&mut client, "400 Bad Request").await;
        };
        return match pool.dial(&host, port).await {
            Ok((upstream, guard, link)) => {
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
                relay(client, upstream, link, rest).await;
                drop(guard);
                Ok(())
            }
            Err(e) => {
                respond(&mut client, "502 Bad Gateway").await?;
                Err(e)
            }
        };
    }

    // Plain HTTP: the target is an absolute URL, e.g. http://example.com/path
    let Some(after_scheme) = target.strip_prefix("http://") else {
        return respond(&mut client, "400 Bad Request").await;
    };
    let (authority, path) = match after_scheme.find('/') {
        Some(i) => (&after_scheme[..i], &after_scheme[i..]),
        None => (after_scheme, "/"),
    };
    let Some((host, port)) = split_host_port(authority, 80) else {
        return respond(&mut client, "400 Bad Request").await;
    };

    // Rewrite to a normal origin request. Ask for one request per connection,
    // so a later request to another site is never sent down this link.
    let mut out = format!("{method} {path} {version}\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let name = line.split(':').next().unwrap_or_default().trim().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive"
        ) {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");

    match pool.dial(&host, port).await {
        Ok((mut upstream, guard, link)) => {
            upstream.write_all(out.as_bytes()).await?;
            if let Some(l) = &link {
                l.tx.fetch_add(out.len() as u64, Ordering::Relaxed);
            }
            relay(client, upstream, link, rest).await;
            drop(guard);
            Ok(())
        }
        Err(e) => {
            respond(&mut client, "502 Bad Gateway").await?;
            Err(e)
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn split_host_port(authority: &str, default_port: u16) -> Option<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        // [ipv6]:port
        let end = rest.find(']')?;
        let host = rest[..end].to_string();
        let port = rest[end + 1..]
            .strip_prefix(':')
            .map(|p| p.parse().ok())
            .unwrap_or(Some(default_port))?;
        return Some((host, port));
    }
    match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => Some((h.to_string(), p.parse().ok()?)),
        _ if !authority.is_empty() => Some((authority.to_string(), default_port)),
        _ => None,
    }
}

async fn respond(client: &mut TcpStream, status: &str) -> io::Result<()> {
    let body = format!("Combinet: {status}\n");
    let msg = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(msg.as_bytes()).await
}

// ---------------------------------------------------------------- relay

/// Copy both directions until either side closes, counting bytes per link.
/// `client` is the app side: a local proxy connection or a tunnel stream.
pub(crate) async fn relay<C>(client: C, upstream: TcpStream, link: Option<Arc<Link>>, early: Vec<u8>)
where
    C: AsyncRead + AsyncWrite + Send + 'static,
{
    let (client_r, client_w) = tokio::io::split(client);
    let (up_r, mut up_w) = upstream.into_split();
    if !early.is_empty() {
        if up_w.write_all(&early).await.is_err() {
            return;
        }
        if let Some(l) = &link {
            l.tx.fetch_add(early.len() as u64, Ordering::Relaxed);
        }
    }
    let up_link = link.clone();
    let watched = link.clone();
    let upload = pump(client_r, up_w, move |n| {
        if let Some(l) = &up_link {
            l.tx.fetch_add(n as u64, Ordering::Relaxed);
        }
    });
    let download = pump(up_r, client_w, move |n| {
        if let Some(l) = &link {
            l.rx.fetch_add(n as u64, Ordering::Relaxed);
        }
    });
    let both = async {
        let _ = tokio::join!(upload, download);
    };
    match watched {
        // If the link dies, close now so the app reconnects over a working
        // link instead of waiting on a connection that will never answer.
        Some(l) => tokio::select! {
            _ = both => {}
            _ = l.closed() => {}
        },
        None => both.await,
    }
}

async fn pump<R, W, F>(mut reader: R, mut writer: W, count: F) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    F: Fn(usize),
{
    let mut buf = vec![0u8; BUF];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            writer.shutdown().await.ok();
            return Ok(());
        }
        writer.write_all(&buf[..n]).await?;
        count(n);
    }
}

#[cfg(test)]
mod tests {
    use super::split_host_port;

    #[test]
    fn host_port() {
        assert_eq!(split_host_port("example.com:443", 80), Some(("example.com".into(), 443)));
        assert_eq!(split_host_port("example.com", 80), Some(("example.com".into(), 80)));
        assert_eq!(split_host_port("[::1]:8080", 80), Some(("::1".into(), 8080)));
        assert_eq!(split_host_port("", 80), None);
    }
}
