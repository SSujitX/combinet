//! Combinet tunnel: the bonding protocol, the virtual network adapter, the
//! bonding client and the relay server.

pub mod bind;
pub mod client;
pub mod device;
pub mod proto;
pub mod server;

pub use bind::LinkBind;
pub use client::{BondClient, BondPath, TrafficHook};
pub use device::{AsyncDevice, PacketStream, TUNNEL_MTU, TunConfig};
pub use proto::{Key, PathStats};
pub use server::ServerConfig;

/// Tunnel addresses: the relay is .1, the client is .2.
pub const RELAY_TUN_ADDR: std::net::Ipv4Addr = std::net::Ipv4Addr::new(10, 77, 0, 1);
pub const CLIENT_TUN_ADDR: std::net::Ipv4Addr = std::net::Ipv4Addr::new(10, 77, 0, 2);
pub const DEFAULT_RELAY_PORT: u16 = 51877;
