//! Finds the network adapters on this PC that can reach the internet.

use std::net::Ipv4Addr;

use serde::Serialize;

/// What kind of connection an adapter is, so the UI can show the right icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum LinkKind {
    Ethernet,
    WiFi,
    Cellular,
    /// A phone shared over USB (RNDIS / Apple mobile ethernet).
    PhoneUsb,
    Other,
}

impl LinkKind {
    pub fn label(self) -> &'static str {
        match self {
            LinkKind::Ethernet => "Ethernet",
            LinkKind::WiFi => "Wi-Fi",
            LinkKind::Cellular => "Mobile data",
            LinkKind::PhoneUsb => "Phone (USB)",
            LinkKind::Other => "Network",
        }
    }
}

/// One network adapter that is, or could become, an internet source.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredLink {
    /// Stable adapter id (the adapter GUID on Windows).
    pub id: String,
    /// Interface index, used to pin sockets to this adapter.
    pub index: u32,
    pub name: String,
    pub description: String,
    pub kind: LinkKind,
    pub ipv4: Option<Ipv4Addr>,
    pub gateway: Option<Ipv4Addr>,
    /// Up, with an IPv4 address and a gateway: it can carry traffic.
    pub connected: bool,
    /// Wi-Fi network name and signal, for connected Wi-Fi adapters.
    pub wifi: Option<crate::wlan::WifiInfo>,
}

impl DiscoveredLink {
    /// Interface index and source address, when the adapter can carry traffic.
    pub fn route(&self) -> Option<(u32, Ipv4Addr)> {
        match (self.connected, self.ipv4) {
            (true, Some(ip)) => Some((self.index, ip)),
            _ => None,
        }
    }
}

/// Adapter descriptions that are virtual or tunnels, never a real internet source.
const VIRTUAL_MARKERS: &[&str] = &[
    "hyper-v",
    "virtualbox",
    "vmware",
    "tap-windows",
    "tap adapter",
    "wireguard",
    "wintun",
    "npcap",
    "loopback",
    "wan miniport",
    "teredo",
    "isatap",
    "6to4",
    "vethernet",
    "docker",
    "zerotier",
    "tailscale",
    "openvpn",
    "wi-fi direct",
    "kernel debug",
];

const PHONE_MARKERS: &[&str] = &["remote ndis", "rndis", "apple mobile device", "iphone", "android"];

pub fn discover() -> Vec<DiscoveredLink> {
    let wifi = crate::wlan::connected();
    let mut links: Vec<DiscoveredLink> = netdev::get_interfaces()
        .into_iter()
        .filter_map(|iface| {
            if iface.is_loopback() {
                return None;
            }
            let description = iface.description.clone().unwrap_or_default();
            let name = iface
                .friendly_name
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| iface.name.clone());
            let haystack = format!("{} {}", description, name).to_lowercase();
            if VIRTUAL_MARKERS.iter().any(|m| haystack.contains(m)) {
                return None;
            }
            if matches!(
                iface.if_type,
                netdev::interface::types::InterfaceType::Tunnel
                    | netdev::interface::types::InterfaceType::Loopback
            ) {
                return None;
            }
            let ipv4 = iface
                .ipv4_addrs()
                .into_iter()
                .find(|ip| !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified());
            let gateway = iface
                .gateway
                .as_ref()
                .and_then(|g| g.ipv4.iter().copied().find(|ip| !ip.is_unspecified()));
            // Without an address and a gateway, an adapter cannot reach the internet.
            let connected = iface.is_oper_up() && ipv4.is_some() && gateway.is_some();

            let kind = if PHONE_MARKERS.iter().any(|m| haystack.contains(m)) {
                LinkKind::PhoneUsb
            } else {
                use netdev::interface::types::InterfaceType as T;
                match iface.if_type {
                    T::Wireless80211 => LinkKind::WiFi,
                    T::Wwan | T::Wwanpp | T::Wwanpp2 => LinkKind::Cellular,
                    T::Ethernet | T::GigabitEthernet | T::FastEthernetT | T::FastEthernetFx => {
                        LinkKind::Ethernet
                    }
                    _ => LinkKind::Other,
                }
            };

            // List idle Wi-Fi and Ethernet adapters too, so the user can see
            // what is available to connect. Other idle adapters are noise.
            if !connected
                && (!matches!(kind, LinkKind::WiFi | LinkKind::Ethernet)
                    || haystack.contains("bluetooth"))
            {
                return None;
            }

            Some(DiscoveredLink {
                id: iface.name.clone(),
                index: iface.index,
                name,
                description,
                kind,
                ipv4,
                gateway,
                connected,
                wifi: wifi.get(&iface.name.to_uppercase()).cloned(),
            })
        })
        .collect();
    // Connected adapters first, then by name.
    links.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
    links
}
