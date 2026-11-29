//! Combinet core: combines every internet connection on the PC (Wi-Fi,
//! Ethernet, USB-tethered phones, mobile broadband) behind one local proxy.
//!
//! Each new connection goes out through the link that has the most spare
//! capacity. A link that stops reaching the internet is skipped until it
//! recovers, so traffic keeps flowing as long as any one link works.

mod bind;
mod capture;
mod dns;
pub mod elevate;
pub mod instance;
pub mod logging;
pub mod startup;
mod engine;
pub mod links;
mod pool;
mod proxy;
pub mod settings;
pub mod snapshot;
pub mod speedtest;
pub mod sysproxy;
pub mod update;
pub mod wlan;
mod vpn;

pub use engine::Engine;
pub use links::LinkKind;
pub use settings::{Mode, Priority, Settings};
pub use speedtest::{
    LinkSpeed, LinkTestStatus, SERVERS, SpeedServer, SpeedTestSnapshot, TestSize, format_mbps,
};
pub use snapshot::{BondLink, BondStatus, LinkHealth, LinkSnapshot, Snapshot, format_bytes, format_rate};
