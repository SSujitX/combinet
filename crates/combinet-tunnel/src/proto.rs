//! Bonding wire protocol, without any I/O.
//!
//! Each UDP datagram is one sealed frame:
//!
//! ```text
//! [kind u8][nonce 24 bytes][ XChaCha20-Poly1305( body ) + 16-byte tag ]
//! ```
//!
//! The nonce is a random 16-byte salt chosen when a `Session` starts plus a
//! 64-bit counter, so nonces never repeat even across restarts with the same
//! key. The kind byte and nonce are authenticated as associated data.
//!
//! Bodies:
//! - data:  `[seq u64][ip packet]` (one sequence across all paths, so the
//!   receiver can put packets back in order)
//! - probe / probe reply: `[id u32][bytes of data received on this path u64]`
//!
//! Probes run every [`PROBE_EVERY`] on every path. They keep paths alive,
//! measure round-trip time, and tell the sender how much of what it sent on a
//! path arrived. The scheduler uses that feedback to give each path a share of
//! the traffic that matches what it can carry.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const HEADER_LEN: usize = 1 + NONCE_LEN;
const TAG_LEN: usize = 16;
/// Bytes a data frame adds around an IP packet.
pub const OVERHEAD: usize = HEADER_LEN + TAG_LEN + 8;

const KIND_DATA: u8 = 1;
const KIND_PROBE: u8 = 2;
const KIND_PROBE_REPLY: u8 = 3;

pub const PROBE_EVERY: Duration = Duration::from_millis(250);
/// A path with no authenticated traffic for this long is not used.
pub const PATH_DEAD_AFTER: Duration = Duration::from_secs(3);
/// Paths learned by a server are forgotten after this much silence.
pub const PATH_FORGET_AFTER: Duration = Duration::from_secs(60);
/// How long a gap in the sequence may hold back later packets.
pub const REORDER_WAIT: Duration = Duration::from_millis(60);
const REORDER_MAX_PENDING: usize = 2048;

/// Starting and minimum share for a path, bytes per second (~4 Mbit/s).
const INITIAL_WEIGHT: f64 = 500_000.0;
const MIN_WEIGHT: f64 = 60_000.0;
const MAX_WEIGHT: f64 = 1.5e9;
const FEEDBACK_WINDOW: Duration = Duration::from_millis(500);

// ------------------------------------------------------------------ key

/// A 32-byte pre-shared key, written as 64 hex characters.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(pub [u8; KEY_LEN]);

impl Key {
    pub fn generate() -> Self {
        let mut k = [0u8; KEY_LEN];
        getrandom::getrandom(&mut k).expect("OS random number generator failed");
        Key(k)
    }

    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() != KEY_LEN * 2 {
            return None;
        }
        let mut k = [0u8; KEY_LEN];
        for (i, byte) in k.iter_mut().enumerate() {
            *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(Key(k))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

// ------------------------------------------------------------------ reorder

/// Puts data packets back in sequence order, waiting a short time for gaps.
struct Reorder {
    next: Option<u64>,
    pending: BTreeMap<u64, (Instant, Vec<u8>)>,
}

impl Reorder {
    fn new() -> Self {
        Self { next: None, pending: BTreeMap::new() }
    }

    fn reset(&mut self) {
        self.next = None;
        self.pending.clear();
    }

    fn push(&mut self, seq: u64, packet: Vec<u8>, now: Instant, out: &mut Vec<Vec<u8>>) {
        // A fresh sequence starts at 0; if we join mid-stream, start here.
        let next = *self.next.get_or_insert(if seq < 1024 { 0 } else { seq });
        if seq < next {
            // Late: its gap was already skipped. TCP copes better with a late
            // packet than with a lost one, so deliver it.
            if next - seq < 100_000 {
                out.push(packet);
            }
            return;
        }
        if seq - next > 1_000_000 {
            // Peer restarted its sequence; start over.
            self.reset();
            self.next = Some(seq);
        }
        if Some(seq) == self.next {
            out.push(packet);
            self.next = Some(seq + 1);
            self.drain(out);
        } else {
            self.pending.insert(seq, (now, packet));
            if self.pending.len() > REORDER_MAX_PENDING {
                self.skip_gap(out);
            }
        }
    }

    fn drain(&mut self, out: &mut Vec<Vec<u8>>) {
        while let Some(next) = self.next {
            match self.pending.remove(&next) {
                Some((_, p)) => {
                    out.push(p);
                    self.next = Some(next + 1);
                }
                None => break,
            }
        }
    }

    fn skip_gap(&mut self, out: &mut Vec<Vec<u8>>) {
        if let Some((&first, _)) = self.pending.iter().next() {
            self.next = Some(first);
            self.drain(out);
        }
    }

    /// Give up on gaps that held packets back too long.
    fn flush(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
        while let Some((_, (arrived, _))) = self.pending.iter().next() {
            if now.duration_since(*arrived) < REORDER_WAIT {
                break;
            }
            self.skip_gap(out);
        }
    }
}

// ------------------------------------------------------------------ paths

#[derive(Debug)]
struct Path {
    last_rx: Option<Instant>,
    created: Instant,
    /// Data bytes we sent on this path.
    tx_bytes: u64,
    /// Data bytes we received on this path.
    rx_bytes: u64,
    srtt: Option<Duration>,
    min_rtt: Option<Duration>,
    /// Share of traffic, in bytes per second this path is believed to carry.
    weight: f64,
    /// Stride-scheduler clock: grows by `len / weight` per packet sent.
    vtime: f64,
    probe_id: u32,
    probes_out: HashMap<u32, Instant>,
    fb_at: Option<Instant>,
    fb_tx: u64,
    fb_peer_rx: u64,
}

impl Path {
    fn new(now: Instant) -> Self {
        Self {
            last_rx: None,
            created: now,
            tx_bytes: 0,
            rx_bytes: 0,
            srtt: None,
            min_rtt: None,
            weight: INITIAL_WEIGHT,
            vtime: 0.0,
            probe_id: 0,
            probes_out: HashMap::new(),
            fb_at: None,
            fb_tx: 0,
            fb_peer_rx: 0,
        }
    }

    fn alive(&self, now: Instant) -> bool {
        self.last_rx.is_some_and(|t| now.duration_since(t) < PATH_DEAD_AFTER)
    }

    /// The peer says it has received `peer_rx` data bytes from us on this path.
    fn feedback(&mut self, peer_rx: u64, now: Instant) {
        let Some(at) = self.fb_at else {
            self.fb_at = Some(now);
            self.fb_tx = self.tx_bytes;
            self.fb_peer_rx = peer_rx;
            return;
        };
        let dt = now.duration_since(at);
        if dt < FEEDBACK_WINDOW {
            return;
        }
        let sent = self.tx_bytes.saturating_sub(self.fb_tx) as f64;
        let got = peer_rx.saturating_sub(self.fb_peer_rx) as f64;
        self.fb_at = Some(now);
        self.fb_tx = self.tx_bytes;
        self.fb_peer_rx = peer_rx;
        if sent < 40_000.0 {
            return; // too little traffic to learn anything
        }
        let delivered_rate = got / dt.as_secs_f64();
        let queued = match (self.srtt, self.min_rtt) {
            (Some(s), Some(m)) => s > m.mul_f32(1.6) + Duration::from_millis(40),
            _ => false,
        };
        if got >= sent * 0.8 && !queued {
            // Keeps up: offer it more.
            self.weight = (self.weight.max(delivered_rate) * 1.12).min(MAX_WEIGHT);
        } else {
            // Losing packets or building a queue: hold it to what it delivers.
            self.weight = (delivered_rate * 0.95).max(MIN_WEIGHT);
        }
    }

    fn observe_rtt(&mut self, rtt: Duration) {
        self.srtt = Some(match self.srtt {
            Some(s) => s.mul_f32(0.8) + rtt.mul_f32(0.2),
            None => rtt,
        });
        self.min_rtt = Some(self.min_rtt.map_or(rtt, |m| m.min(rtt)));
    }
}

/// Live numbers for one path, for display.
#[derive(Clone, Debug)]
pub struct PathStats<P> {
    pub id: P,
    pub alive: bool,
    pub rtt: Option<Duration>,
    pub weight: f64,
    pub tx_bytes: u64,
    pub rx_bytes: u64,
}

// ------------------------------------------------------------------ session

/// What the caller should do after a datagram arrives or time passes.
#[derive(Default)]
pub struct Output<P> {
    /// Decrypted IP packets, in order, for the local TUN device.
    pub deliver: Vec<Vec<u8>>,
    /// Frames to send: (path, bytes).
    pub send: Vec<(P, Vec<u8>)>,
}

/// One end of a bonded tunnel. `P` identifies a path: a link name on the
/// client, the peer's socket address on the server.
pub struct Session<P: Clone + Eq + Hash> {
    cipher: XChaCha20Poly1305,
    salt: [u8; 16],
    counter: u64,
    seq: u64,
    paths: HashMap<P, Path>,
    /// Learn new paths from authenticated datagrams (server side).
    learn_paths: bool,
    peer_salt: Option<[u8; 16]>,
    reorder: Reorder,
    last_probe: Option<Instant>,
}

impl<P: Clone + Eq + Hash> Session<P> {
    pub fn new(key: &Key, learn_paths: bool) -> Self {
        let mut salt = [0u8; 16];
        getrandom::getrandom(&mut salt).expect("OS random number generator failed");
        Self {
            cipher: XChaCha20Poly1305::new((&key.0).into()),
            salt,
            counter: 0,
            seq: 0,
            paths: HashMap::new(),
            learn_paths,
            peer_salt: None,
            reorder: Reorder::new(),
            last_probe: None,
        }
    }

    pub fn add_path(&mut self, id: P, now: Instant) {
        let min_vtime = self.min_vtime();
        self.paths.entry(id).or_insert_with(|| {
            let mut p = Path::new(now);
            p.vtime = min_vtime;
            p
        });
    }

    pub fn remove_path(&mut self, id: &P) {
        self.paths.remove(id);
    }

    pub fn has_path(&self, id: &P) -> bool {
        self.paths.contains_key(id)
    }

    pub fn any_alive(&self, now: Instant) -> bool {
        self.paths.values().any(|p| p.alive(now))
    }

    pub fn stats(&self, now: Instant) -> Vec<PathStats<P>> {
        self.paths
            .iter()
            .map(|(id, p)| PathStats {
                id: id.clone(),
                alive: p.alive(now),
                rtt: p.srtt,
                weight: p.weight,
                tx_bytes: p.tx_bytes,
                rx_bytes: p.rx_bytes,
            })
            .collect()
    }

    fn min_vtime(&self) -> f64 {
        self.paths.values().map(|p| p.vtime).reduce(f64::min).unwrap_or(0.0)
    }

    fn seal(&mut self, kind: u8, body: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; NONCE_LEN];
        nonce[..16].copy_from_slice(&self.salt);
        nonce[16..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter += 1;
        let mut frame = Vec::with_capacity(HEADER_LEN + body.len() + TAG_LEN);
        frame.push(kind);
        frame.extend_from_slice(&nonce);
        let sealed = self
            .cipher
            .encrypt(XNonce::from_slice(&nonce), Payload { msg: body, aad: &frame[..HEADER_LEN] })
            .expect("encryption cannot fail for valid sizes");
        frame.extend_from_slice(&sealed);
        frame
    }

    fn open(&self, frame: &[u8]) -> Option<(u8, [u8; 16], Vec<u8>)> {
        if frame.len() < HEADER_LEN + TAG_LEN {
            return None;
        }
        let (header, sealed) = frame.split_at(HEADER_LEN);
        let body = self
            .cipher
            .decrypt(XNonce::from_slice(&header[1..]), Payload { msg: sealed, aad: header })
            .ok()?;
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&header[1..17]);
        Some((header[0], salt, body))
    }

    /// Pick the path for the next data packet: the alive path whose share is
    /// most behind (stride scheduling by weight).
    fn pick_path(&mut self, now: Instant) -> Option<P> {
        let mut best: Option<(&P, f64)> = None;
        let any_alive = self.paths.values().any(|p| p.alive(now));
        for (id, p) in &self.paths {
            if any_alive && !p.alive(now) {
                continue;
            }
            if best.is_none_or(|(_, v)| p.vtime < v) {
                best = Some((id, p.vtime));
            }
        }
        best.map(|(id, _)| id.clone())
    }

    /// Seal an outgoing IP packet and choose the path it goes on.
    pub fn send_packet(&mut self, packet: &[u8], now: Instant) -> Option<(P, Vec<u8>)> {
        let path_id = self.pick_path(now)?;
        let mut body = Vec::with_capacity(8 + packet.len());
        body.extend_from_slice(&self.seq.to_be_bytes());
        body.extend_from_slice(packet);
        self.seq += 1;
        let frame = self.seal(KIND_DATA, &body);
        let len = frame.len() as f64;
        let alive: Vec<f64> = self.paths.values().filter(|p| p.alive(now)).map(|p| p.vtime).collect();
        let floor = alive.iter().cloned().fold(f64::INFINITY, f64::min);
        let p = self.paths.get_mut(&path_id)?;
        // A path that sat idle or dead must not burst to catch up.
        if floor.is_finite() && p.vtime < floor {
            p.vtime = floor;
        }
        p.vtime += len / p.weight;
        p.tx_bytes += len as u64;
        Some((path_id, frame))
    }

    /// Handle a datagram that arrived on `path`.
    pub fn receive(&mut self, path: P, frame: &[u8], now: Instant) -> Output<P> {
        let mut out = Output { deliver: Vec::new(), send: Vec::new() };
        let Some((kind, salt, body)) = self.open(frame) else {
            return out; // not ours, or tampered
        };
        if self.peer_salt != Some(salt) {
            if self.peer_salt.is_some() {
                // The peer restarted: its sequence starts again.
                self.reorder.reset();
            }
            self.peer_salt = Some(salt);
        }
        if !self.paths.contains_key(&path) {
            if !self.learn_paths {
                return out;
            }
            self.add_path(path.clone(), now);
        }
        let frame_len = frame.len() as u64;
        {
            let p = self.paths.get_mut(&path).expect("path exists");
            p.last_rx = Some(now);
            if kind == KIND_DATA {
                p.rx_bytes += frame_len;
            }
        }
        match kind {
            KIND_DATA if body.len() >= 8 => {
                let seq = u64::from_be_bytes(body[..8].try_into().unwrap());
                self.reorder.push(seq, body[8..].to_vec(), now, &mut out.deliver);
            }
            KIND_PROBE | KIND_PROBE_REPLY if body.len() >= 12 => {
                let id = u32::from_be_bytes(body[..4].try_into().unwrap());
                let peer_rx = u64::from_be_bytes(body[4..12].try_into().unwrap());
                let p = self.paths.get_mut(&path).expect("path exists");
                p.feedback(peer_rx, now);
                if kind == KIND_PROBE {
                    let mut reply = Vec::with_capacity(12);
                    reply.extend_from_slice(&id.to_be_bytes());
                    reply.extend_from_slice(&p.rx_bytes.to_be_bytes());
                    let frame = self.seal(KIND_PROBE_REPLY, &reply);
                    out.send.push((path, frame));
                } else if let Some(sent) = p.probes_out.remove(&id) {
                    p.observe_rtt(now.duration_since(sent));
                }
            }
            _ => {}
        }
        out
    }

    /// Call often (every ~20 ms): sends probes and releases held packets.
    pub fn poll(&mut self, now: Instant) -> Output<P> {
        let mut out = Output { deliver: Vec::new(), send: Vec::new() };
        self.reorder.flush(now, &mut out.deliver);

        if self.learn_paths {
            self.paths.retain(|_, p| {
                now.duration_since(p.last_rx.unwrap_or(p.created)) < PATH_FORGET_AFTER
            });
        }

        if self.last_probe.is_none_or(|t| now.duration_since(t) >= PROBE_EVERY) {
            self.last_probe = Some(now);
            let ids: Vec<P> = self.paths.keys().cloned().collect();
            for id in ids {
                let (probe_id, rx) = {
                    let p = self.paths.get_mut(&id).expect("path exists");
                    p.probe_id = p.probe_id.wrapping_add(1);
                    p.probes_out.retain(|_, t| now.duration_since(*t) < Duration::from_secs(5));
                    p.probes_out.insert(p.probe_id, now);
                    (p.probe_id, p.rx_bytes)
                };
                let mut body = Vec::with_capacity(12);
                body.extend_from_slice(&probe_id.to_be_bytes());
                body.extend_from_slice(&rx.to_be_bytes());
                let frame = self.seal(KIND_PROBE, &body);
                out.send.push((id, frame));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Session<&'static str>, Session<&'static str>) {
        let key = Key::generate();
        (Session::new(&key, false), Session::new(&key, true))
    }

    /// Run probes back and forth so both ends see every path as alive.
    fn handshake(client: &mut Session<&'static str>, server: &mut Session<&'static str>, now: Instant) {
        let probes = client.poll(now);
        for (path, frame) in probes.send {
            let reply = server.receive(path, &frame, now);
            for (rp, rf) in reply.send {
                client.receive(rp, &rf, now);
            }
        }
    }

    #[test]
    fn key_hex_roundtrip() {
        let k = Key::generate();
        assert_eq!(Key::from_hex(&k.to_hex()), Some(k));
        assert!(Key::from_hex("abc").is_none());
    }

    #[test]
    fn data_roundtrip_and_wrong_key_rejected() {
        let (mut c, mut s) = pair();
        let now = Instant::now();
        c.add_path("eth", now);
        handshake(&mut c, &mut s, now);
        let (path, frame) = c.send_packet(b"hello", now).unwrap();
        let out = s.receive(path, &frame, now);
        assert_eq!(out.deliver, vec![b"hello".to_vec()]);

        let mut stranger: Session<&str> = Session::new(&Key::generate(), true);
        assert!(stranger.receive("eth", &frame, now).deliver.is_empty());
        let mut tampered = frame.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(s.receive("eth", &tampered, now).deliver.is_empty());
    }

    #[test]
    fn reorders_across_paths() {
        let (mut c, mut s) = pair();
        let now = Instant::now();
        c.add_path("a", now);
        c.add_path("b", now);
        handshake(&mut c, &mut s, now);
        let frames: Vec<_> = (0..6u8).map(|i| c.send_packet(&[i], now).unwrap()).collect();
        // Both paths get used.
        assert!(frames.iter().any(|(p, _)| *p == "a") && frames.iter().any(|(p, _)| *p == "b"));
        // Deliver in a scrambled order; they come out in order.
        let mut got = Vec::new();
        for i in [1usize, 0, 3, 2, 5, 4] {
            let (p, f) = &frames[i];
            got.extend(s.receive(*p, f, now).deliver);
        }
        assert_eq!(got, (0..6u8).map(|i| vec![i]).collect::<Vec<_>>());
    }

    #[test]
    fn gap_is_skipped_after_wait() {
        let (mut c, mut s) = pair();
        let now = Instant::now();
        c.add_path("a", now);
        handshake(&mut c, &mut s, now);
        let f0 = c.send_packet(&[0], now).unwrap();
        let _lost = c.send_packet(&[1], now).unwrap();
        let f2 = c.send_packet(&[2], now).unwrap();
        assert_eq!(s.receive(f0.0, &f0.1, now).deliver, vec![vec![0]]);
        assert!(s.receive(f2.0, &f2.1, now).deliver.is_empty());
        let later = now + REORDER_WAIT + Duration::from_millis(1);
        assert_eq!(s.poll(later).deliver, vec![vec![2]]);
    }

    #[test]
    fn dead_path_gets_no_traffic() {
        let (mut c, mut s) = pair();
        let now = Instant::now();
        c.add_path("a", now);
        c.add_path("b", now);
        handshake(&mut c, &mut s, now);
        // Only "a" keeps answering.
        let later = now + PATH_DEAD_AFTER + Duration::from_millis(10);
        let probes = c.poll(later);
        for (path, frame) in probes.send {
            if path == "a" {
                for (rp, rf) in s.receive(path, &frame, later).send {
                    c.receive(rp, &rf, later);
                }
            }
        }
        for i in 0..20u8 {
            assert_eq!(c.send_packet(&[i], later).unwrap().0, "a");
        }
    }

    #[test]
    fn weights_split_traffic() {
        let (mut c, mut s) = pair();
        let now = Instant::now();
        c.add_path("fast", now);
        c.add_path("slow", now);
        handshake(&mut c, &mut s, now);
        c.paths.get_mut("fast").unwrap().weight = 3_000_000.0;
        c.paths.get_mut("slow").unwrap().weight = 1_000_000.0;
        let mut fast = 0;
        for _ in 0..400 {
            if c.send_packet(&[0u8; 1000], now).unwrap().0 == "fast" {
                fast += 1;
            }
        }
        assert!((280..=320).contains(&fast), "fast got {fast} of 400");
    }
}
