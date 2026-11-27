use std::net::Ipv4Addr;

use crate::links::LinkKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkHealth {
    /// Found, first internet check still running.
    Checking,
    /// Reached the internet on the last check.
    Online,
    /// Unplugged or failed the internet check.
    Offline,
}

/// One internet connection as the UI shows it.
#[derive(Clone, Debug)]
pub struct LinkSnapshot {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: LinkKind,
    pub ipv4: Ipv4Addr,
    pub gateway: Option<Ipv4Addr>,
    pub present: bool,
    pub health: LinkHealth,
    pub latency_ms: Option<u32>,
    /// The user has this link switched on.
    pub enabled: bool,
    /// Bytes per second.
    pub down_bps: f64,
    pub up_bps: f64,
    pub connections: usize,
    pub total_down: u64,
    pub total_up: u64,
}

impl LinkSnapshot {
    /// Online and switched on: new connections may use it.
    pub fn in_use(&self) -> bool {
        self.enabled && self.present && self.health == LinkHealth::Online
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub running: bool,
    pub port: u16,
    pub system_proxy: bool,
    pub sticky_sites: bool,
    pub links: Vec<LinkSnapshot>,
    pub down_bps: f64,
    pub up_bps: f64,
    pub connections: usize,
    /// Last error from turning on, shown to the user.
    pub error: Option<String>,
}

impl Snapshot {
    pub fn links_in_use(&self) -> usize {
        self.links.iter().filter(|l| l.in_use()).count()
    }
}

/// "12.4 MB/s", "830 KB/s", "0 B/s"
pub fn format_rate(bytes_per_sec: f64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

pub fn format_bytes(bytes: f64) -> String {
    let b = bytes.max(0.0);
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{:.0} B", b)
    }
}
