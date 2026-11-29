//! The public handle the UI talks to.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use combinet_tunnel::{BondClient, BondPath, DEFAULT_RELAY_PORT, Key, LinkBind};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

use crate::pool::Pool;
use crate::settings::{Mode, Settings};
use crate::snapshot::{BondLink, BondStatus, Snapshot};
use crate::speedtest::{self, SpeedServer, SpeedTestRun, SpeedTestSnapshot, TestSize};
use crate::{capture, elevate, proxy, sysproxy, vpn};

const HEALTH_EVERY: Duration = Duration::from_secs(3);
const RATE_EVERY: Duration = Duration::from_secs(1);
/// How often bonded mode re-checks which links to use.
const BOND_PATHS_EVERY: Duration = Duration::from_secs(2);

enum Active {
    Proxy {
        accept: JoinHandle<()>,
        port: u16,
        system_proxy: bool,
    },
    EveryApp {
        task: JoinHandle<()>,
        _tunnel: vpn::Tunnel,
    },
    Bonded {
        client: Arc<BondClient>,
        updater: JoinHandle<()>,
        relay: SocketAddrV4,
        _tunnel: vpn::Tunnel,
    },
}

impl Active {
    fn mode(&self) -> Mode {
        match self {
            Active::Proxy { .. } => Mode::Proxy,
            Active::EveryApp { .. } => Mode::EveryApp,
            Active::Bonded { .. } => Mode::Bonded,
        }
    }
}

/// Owns the network runtime. Adapter discovery and health checks run as soon
/// as it starts, so the UI can show connections before the user turns it on.
pub struct Engine {
    runtime: Runtime,
    pool: Arc<Pool>,
    settings: Mutex<Settings>,
    active: Mutex<Option<Active>>,
    error: Mutex<Option<String>>,
    speed_test: Mutex<Option<Arc<SpeedTestRun>>>,
    updater: crate::update::Updater,
}

impl Engine {
    pub fn start(settings: Settings) -> Result<Arc<Self>> {
        // A previous run that crashed may have left Windows pointing at us.
        if let Err(e) = sysproxy::restore_if_left_on() {
            log::warn!("could not restore earlier proxy settings: {e:#}");
        }

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("combinet-net")
            .enable_all()
            .build()
            .context("could not start the network runtime")?;
        let pool = Arc::new(Pool::new(settings.disabled_links.clone(), settings.link_priority.clone(), settings.sticky_sites));
        pool.refresh_adapters();

        let monitor_pool = pool.clone();
        runtime.spawn(async move {
            let mut last_health = Instant::now() - HEALTH_EVERY;
            let mut last_rate = Instant::now();
            loop {
                if last_health.elapsed() >= HEALTH_EVERY {
                    last_health = Instant::now();
                    let p = monitor_pool.clone();
                    // Adapter scans call into Windows; keep them off the async workers.
                    let _ = tokio::task::spawn_blocking(move || p.refresh_adapters()).await;
                    let p = monitor_pool.clone();
                    tokio::spawn(async move {
                        p.check_health().await;
                        p.refresh_public_ips().await;
                    });
                }
                tokio::time::sleep(RATE_EVERY).await;
                monitor_pool.update_rates(last_rate.elapsed());
                last_rate = Instant::now();
            }
        });

        let updater = crate::update::Updater::start(runtime.handle().clone());
        Ok(Arc::new(Self {
            updater,
            runtime,
            pool,
            settings: Mutex::new(settings),
            active: Mutex::new(None),
            error: Mutex::new(None),
            speed_test: Mutex::new(None),
        }))
    }

    pub fn is_running(&self) -> bool {
        self.active.lock().unwrap().is_some()
    }

    /// Start carrying traffic in the configured mode.
    pub fn turn_on(&self) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        if active.is_some() {
            return Ok(());
        }
        let settings = self.settings.lock().unwrap().clone();
        let result = match settings.mode {
            Mode::Proxy => self.start_proxy(&settings),
            Mode::EveryApp => self.start_every_app(),
            Mode::Bonded => self.start_bonded(&settings),
        };
        match result {
            Ok(a) => {
                *active = Some(a);
                *self.error.lock().unwrap() = None;
                Ok(())
            }
            Err(e) => {
                self.pool.set_allow_direct(true);
                *self.error.lock().unwrap() = Some(format!("{e:#}"));
                Err(e)
            }
        }
    }

    fn start_proxy(&self, settings: &Settings) -> Result<Active> {
        let (listener, port) = self
            .runtime
            .block_on(async {
                // Use the configured port, or the next free one.
                let mut last = None;
                for port in settings.port..settings.port.saturating_add(10) {
                    match tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
                        Ok(l) => return Ok((l, port)),
                        Err(e) => last = Some(e),
                    }
                }
                Err(last.unwrap())
            })
            .with_context(|| format!("port {} is busy", settings.port))?;
        let accept = self.runtime.spawn(proxy::serve(listener, self.pool.clone()));
        if settings.system_proxy {
            if let Err(e) = sysproxy::enable(port) {
                accept.abort();
                return Err(e.context("could not change Windows proxy settings"));
            }
        }
        Ok(Active::Proxy { accept, port, system_proxy: settings.system_proxy })
    }

    fn start_every_app(&self) -> Result<Active> {
        anyhow::ensure!(elevate::is_elevated(), "Every app mode needs Combinet to run as administrator.");
        let _guard = self.runtime.enter();
        let tunnel = vpn::open()?;
        // With the tunnel holding the default route, a "direct" connection
        // would loop straight back into it.
        self.pool.set_allow_direct(false);
        let task = self.runtime.spawn(capture::run(tunnel.device.clone(), self.pool.clone()));
        Ok(Active::EveryApp { task, _tunnel: tunnel })
    }

    fn start_bonded(&self, settings: &Settings) -> Result<Active> {
        anyhow::ensure!(elevate::is_elevated(), "Bonded mode needs Combinet to run as administrator.");
        let key = Key::from_hex(&settings.relay_key)
            .context("set the relay key first (64 hex characters from combinet-relay genkey)")?;
        let relay = resolve_relay(&settings.relay_server)?;
        let _guard = self.runtime.enter();
        let tunnel = vpn::open()?;
        self.pool.set_allow_direct(false);

        let pool = self.pool.clone();
        let hook: combinet_tunnel::TrafficHook = Arc::new(move |id, tx, rx| pool.add_traffic(id, tx, rx));
        let client = Arc::new(BondClient::start(&key, tunnel.device.clone(), Some(hook)));

        let pool = self.pool.clone();
        let paths_client = client.clone();
        let server = SocketAddr::V4(relay);
        let updater = self.runtime.spawn(async move {
            loop {
                let paths: Vec<BondPath> = pool
                    .bond_routes()
                    .into_iter()
                    .map(|(id, index, ip)| BondPath { id, bind: LinkBind::Interface { index, ip }, server })
                    .collect();
                paths_client.set_paths(&paths);
                tokio::time::sleep(BOND_PATHS_EVERY).await;
            }
        });
        Ok(Active::Bonded { client, updater, relay, _tunnel: tunnel })
    }

    /// Stop carrying traffic and put Windows back the way it was.
    /// Proxy connections already open finish on their own.
    pub fn turn_off(&self) -> Result<()> {
        let Some(active) = self.active.lock().unwrap().take() else {
            return Ok(());
        };
        let result = match active {
            Active::Proxy { accept, system_proxy, .. } => {
                accept.abort();
                if system_proxy {
                    sysproxy::disable().context("could not restore Windows proxy settings")
                } else {
                    Ok(())
                }
            }
            Active::EveryApp { task, _tunnel } => {
                task.abort();
                drop(_tunnel);
                Ok(())
            }
            Active::Bonded { client, updater, _tunnel, .. } => {
                updater.abort();
                drop(client);
                drop(_tunnel);
                Ok(())
            }
        };
        self.pool.set_allow_direct(true);
        result
    }

    pub fn mode(&self) -> Mode {
        self.settings.lock().unwrap().mode
    }

    /// Choose how traffic is carried. If Combinet is on, it restarts in the
    /// new mode.
    pub fn set_mode(&self, mode: Mode) -> Result<()> {
        let was_on = self.is_running();
        if was_on {
            self.turn_off()?;
        }
        {
            let mut s = self.settings.lock().unwrap();
            s.mode = mode;
            s.save();
        }
        *self.error.lock().unwrap() = None;
        if was_on { self.turn_on() } else { Ok(()) }
    }

    pub fn updater(&self) -> &crate::update::Updater {
        &self.updater
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    /// Change startup options, save them, and update Windows' startup entries.
    pub fn update_startup(&self, edit: impl FnOnce(&mut Settings)) -> Result<crate::startup::SyncResult> {
        let settings = {
            let mut s = self.settings.lock().unwrap();
            edit(&mut s);
            s.save();
            s.clone()
        };
        crate::startup::sync(&settings)
    }

    /// Save the relay server address and key for bonded mode.
    pub fn set_relay(&self, server: &str, key: &str) -> Result<()> {
        let server = server.trim();
        let key = key.trim().to_ascii_lowercase();
        anyhow::ensure!(!server.is_empty(), "enter the relay server address");
        anyhow::ensure!(Key::from_hex(&key).is_some(), "the key must be 64 hex characters");
        let mut s = self.settings.lock().unwrap();
        s.relay_server = server.to_string();
        s.relay_key = key;
        s.save();
        Ok(())
    }

    pub fn relay_settings(&self) -> (String, String) {
        let s = self.settings.lock().unwrap();
        (s.relay_server.clone(), s.relay_key.clone())
    }

    /// Look for new or changed adapters now instead of waiting for the next scan.
    pub fn rescan(&self) {
        let pool = self.pool.clone();
        self.runtime.spawn(async move {
            let p = pool.clone();
            let _ = tokio::task::spawn_blocking(move || p.refresh_adapters()).await;
            pool.check_health().await;
        });
    }

    /// Start a download speed test over the given connections at once (all
    /// connected ones when `links` is `None`). Replaces a running test.
    pub fn start_speed_test(&self, server: SpeedServer, size: TestSize, links: Option<&[String]>) {
        let mut slot = self.speed_test.lock().unwrap();
        if let Some(old) = slot.take() {
            old.cancel();
        }
        *slot = Some(speedtest::start(&self.runtime, server, size, self.pool.test_routes(links)));
    }

    pub fn stop_speed_test(&self) {
        if let Some(run) = self.speed_test.lock().unwrap().as_ref() {
            run.cancel();
        }
    }

    /// The current or last speed test, if one was started.
    pub fn speed_test(&self) -> Option<SpeedTestSnapshot> {
        self.speed_test.lock().unwrap().as_ref().map(|r| r.snapshot())
    }

    pub fn set_link_enabled(&self, id: &str, enabled: bool) {
        let disabled = self.pool.set_link_enabled(id, enabled);
        let mut s = self.settings.lock().unwrap();
        s.disabled_links = disabled;
        s.save();
    }

    /// Remember the window size; written to disk by `save_settings`.
    pub fn note_window_size(&self, width: f32, height: f32) {
        self.settings.lock().unwrap().window_size = Some((width.round(), height.round()));
    }

    pub fn save_settings(&self) {
        self.settings.lock().unwrap().save();
    }

    /// Main carries most traffic; Backup is used only when nothing else works.
    pub fn set_link_priority(&self, id: &str, priority: crate::settings::Priority) {
        let priorities = self.pool.set_link_priority(id, priority);
        let mut s = self.settings.lock().unwrap();
        s.link_priority = priorities;
        s.save();
    }

    pub fn set_sticky_sites(&self, on: bool) {
        self.pool.set_sticky_sites(on);
        let mut s = self.settings.lock().unwrap();
        s.sticky_sites = on;
        s.save();
    }

    pub fn snapshot(&self) -> Snapshot {
        let links = self.pool.snapshot();
        let settings = self.settings.lock().unwrap();
        let active = self.active.lock().unwrap();
        let bond = match active.as_ref() {
            Some(Active::Bonded { client, relay, .. }) => Some(BondStatus {
                relay: relay.to_string(),
                connected: client.connected(),
                links: client
                    .stats()
                    .into_iter()
                    .map(|p| BondLink {
                        id: p.id,
                        alive: p.alive,
                        rtt_ms: p.rtt.map(|r| r.as_millis() as u32),
                        share_bps: p.weight,
                    })
                    .collect(),
            }),
            _ => None,
        };
        Snapshot {
            running: active.is_some(),
            mode: active.as_ref().map(|a| a.mode()).unwrap_or(settings.mode),
            elevated: elevate::is_elevated(),
            relay_configured: !settings.relay_server.is_empty() && Key::from_hex(&settings.relay_key).is_some(),
            port: match active.as_ref() {
                Some(Active::Proxy { port, .. }) => *port,
                _ => settings.port,
            },
            system_proxy: settings.system_proxy,
            sticky_sites: settings.sticky_sites,
            down_bps: links.iter().map(|l| l.down_bps).sum(),
            up_bps: links.iter().map(|l| l.up_bps).sum(),
            connections: links.iter().map(|l| l.connections).sum(),
            links,
            bond,
            error: self.error.lock().unwrap().clone(),
        }
    }
}

/// "host" or "host:port" to an IPv4 socket address. Resolved before the
/// tunnel comes up, while DNS still uses the normal route.
fn resolve_relay(server: &str) -> Result<SocketAddrV4> {
    let server = server.trim();
    anyhow::ensure!(!server.is_empty(), "set the relay server address first");
    let with_port = if server.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        server.to_string()
    } else {
        format!("{server}:{DEFAULT_RELAY_PORT}")
    };
    with_port
        .to_socket_addrs()
        .with_context(|| format!("could not find relay server {server}"))?
        .find_map(|a| match a {
            SocketAddr::V4(v4) => Some(v4),
            _ => None,
        })
        .with_context(|| format!("relay server {server} has no IPv4 address"))
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.turn_off();
    }
}
