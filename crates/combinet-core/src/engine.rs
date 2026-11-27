//! The public handle the UI talks to.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

use crate::pool::Pool;
use crate::settings::Settings;
use crate::snapshot::Snapshot;
use crate::speedtest::{self, SpeedServer, SpeedTestRun, SpeedTestSnapshot, TestSize};
use crate::{proxy, sysproxy};

const HEALTH_EVERY: Duration = Duration::from_secs(3);
const RATE_EVERY: Duration = Duration::from_secs(1);

struct Running {
    accept: JoinHandle<()>,
    port: u16,
    system_proxy: bool,
}

/// Owns the network runtime. Adapter discovery and health checks run as soon
/// as it starts, so the UI can show connections before the user turns it on.
pub struct Engine {
    runtime: Runtime,
    pool: Arc<Pool>,
    settings: Mutex<Settings>,
    running: Mutex<Option<Running>>,
    error: Mutex<Option<String>>,
    speed_test: Mutex<Option<Arc<SpeedTestRun>>>,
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
        let pool = Arc::new(Pool::new(settings.disabled_links.clone(), settings.sticky_sites));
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
                    tokio::spawn(async move { p.check_health().await });
                }
                tokio::time::sleep(RATE_EVERY).await;
                monitor_pool.update_rates(last_rate.elapsed());
                last_rate = Instant::now();
            }
        });

        Ok(Arc::new(Self {
            runtime,
            pool,
            settings: Mutex::new(settings),
            running: Mutex::new(None),
            error: Mutex::new(None),
            speed_test: Mutex::new(None),
        }))
    }

    pub fn is_running(&self) -> bool {
        self.running.lock().unwrap().is_some()
    }

    /// Start the local proxy and, if configured, point Windows at it.
    pub fn turn_on(&self) -> Result<()> {
        let mut running = self.running.lock().unwrap();
        if running.is_some() {
            return Ok(());
        }
        let result = (|| -> Result<Running> {
            let settings = self.settings.lock().unwrap().clone();
            let (listener, port) = self.runtime.block_on(async {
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
            Ok(Running { accept, port, system_proxy: settings.system_proxy })
        })();
        match result {
            Ok(r) => {
                *running = Some(r);
                *self.error.lock().unwrap() = None;
                Ok(())
            }
            Err(e) => {
                *self.error.lock().unwrap() = Some(format!("{e:#}"));
                Err(e)
            }
        }
    }

    /// Stop accepting new connections and restore Windows proxy settings.
    /// Connections already open finish on their own.
    pub fn turn_off(&self) -> Result<()> {
        let Some(r) = self.running.lock().unwrap().take() else {
            return Ok(());
        };
        r.accept.abort();
        if r.system_proxy {
            sysproxy::disable().context("could not restore Windows proxy settings")?;
        }
        Ok(())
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

    pub fn set_sticky_sites(&self, on: bool) {
        self.pool.set_sticky_sites(on);
        let mut s = self.settings.lock().unwrap();
        s.sticky_sites = on;
        s.save();
    }

    pub fn snapshot(&self) -> Snapshot {
        let links = self.pool.snapshot();
        let settings = self.settings.lock().unwrap();
        let running = self.running.lock().unwrap();
        Snapshot {
            running: running.is_some(),
            port: running.as_ref().map(|r| r.port).unwrap_or(settings.port),
            system_proxy: settings.system_proxy,
            sticky_sites: settings.sticky_sites,
            down_bps: links.iter().map(|l| l.down_bps).sum(),
            up_bps: links.iter().map(|l| l.up_bps).sum(),
            connections: links.iter().map(|l| l.connections).sum(),
            links,
            error: self.error.lock().unwrap().clone(),
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.turn_off();
    }
}
