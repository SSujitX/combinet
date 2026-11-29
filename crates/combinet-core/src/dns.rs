//! A small DNS client that asks over one chosen link.
//!
//! Windows sends name lookups through whichever adapter it prefers and can
//! wait many seconds when that adapter has just died. Asking over every live
//! link ourselves means a lookup survives one link going away.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use combinet_tunnel::{LinkBind, bind::udp_via};

/// Public resolvers, two providers so one outage does not matter.
pub(crate) const SERVERS: [SocketAddrV4; 2] = [
    SocketAddrV4::new(Ipv4Addr::new(1, 1, 1, 1), 53),
    SocketAddrV4::new(Ipv4Addr::new(8, 8, 8, 8), 53),
];
const TIMEOUT: Duration = Duration::from_millis(2500);

/// IPv4 addresses for `host`, asked from `server` over the link `route`.
/// An empty list is a real answer: the name has no IPv4 address.
pub(crate) async fn query(route: (u32, Ipv4Addr), server: SocketAddrV4, host: &str) -> io::Result<Vec<Ipv4Addr>> {
    let id = random_id();
    let message = build_query(id, host).ok_or_else(|| io::Error::other("not a valid host name"))?;
    let sock = udp_via(&LinkBind::Interface { index: route.0, ip: route.1 }, SocketAddr::V4(server))?;
    sock.send(&message).await?;
    let mut buf = [0u8; 1500];
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let n = sock.recv(&mut buf).await?;
            if let Some(answer) = parse_answer(id, &buf[..n]) {
                return Ok(answer);
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no DNS answer"))?
}

fn random_id() -> u16 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish() as u16
}

/// A standard query for the A record of `host`.
fn build_query(id: u16, host: &str) -> Option<Vec<u8>> {
    let mut m = Vec::with_capacity(32 + host.len());
    m.extend_from_slice(&id.to_be_bytes());
    m.extend_from_slice(&[0x01, 0x00]); // recursion desired
    m.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // one question
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 || !label.is_ascii() {
            return None;
        }
        m.push(label.len() as u8);
        m.extend_from_slice(label.as_bytes());
    }
    m.push(0);
    m.extend_from_slice(&[0, 1, 0, 1]); // type A, class IN
    Some(m)
}

/// The A records in a reply to query `id`; `None` if this is not that reply.
fn parse_answer(id: u16, m: &[u8]) -> Option<Vec<Ipv4Addr>> {
    if m.len() < 12 || u16::from_be_bytes([m[0], m[1]]) != id || m[2] & 0x80 == 0 {
        return None;
    }
    let questions = u16::from_be_bytes([m[4], m[5]]) as usize;
    let answers = u16::from_be_bytes([m[6], m[7]]) as usize;
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(m, at)? + 4;
    }
    let mut found = Vec::new();
    for _ in 0..answers {
        at = skip_name(m, at)?;
        let head = m.get(at..at + 10)?;
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let length = u16::from_be_bytes([head[8], head[9]]) as usize;
        at += 10;
        let data = m.get(at..at + length)?;
        if kind == 1 && length == 4 {
            found.push(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        at += length;
    }
    Some(found)
}

/// The offset just past the name that starts at `at`.
fn skip_name(m: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *m.get(at)? as usize;
        if len & 0xC0 == 0xC0 {
            return Some(at + 2); // a pointer ends the name
        }
        if len == 0 {
            return Some(at + 1);
        }
        at += 1 + len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_query() {
        let q = build_query(0x1234, "a.example.com").unwrap();
        assert_eq!(&q[..2], &[0x12, 0x34]);
        assert_eq!(&q[12..], b"\x01a\x07example\x03com\x00\x00\x01\x00\x01");
        assert!(build_query(1, "bad..name").is_none());
    }

    #[test]
    fn reads_an_answer() {
        // Reply for a.example.com: one CNAME, then one A record 93.184.216.34.
        let mut m = build_query(7, "a.example.com").unwrap();
        m[2] = 0x81;
        m[3] = 0x80;
        m[7] = 2; // two answers
        m.extend_from_slice(&[0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xC0, 14]);
        m.extend_from_slice(&[0xC0, 14, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34]);
        assert_eq!(parse_answer(7, &m), Some(vec![Ipv4Addr::new(93, 184, 216, 34)]));
        assert_eq!(parse_answer(8, &m), None); // someone else's reply
    }
}
