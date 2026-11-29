//! combinet-cli [--port N] [--system-proxy] [--seconds N]
//!
//! Runs the combined proxy without the GUI and prints link status every two
//! seconds. Without --system-proxy, Windows settings are left untouched; point
//! an app at http://127.0.0.1:PORT or socks5://127.0.0.1:PORT yourself.

use std::time::{Duration, Instant};

use combinet_core::{Engine, LinkHealth, SERVERS, Settings, TestSize, format_mbps, format_rate};

fn main() -> anyhow::Result<()> {
    combinet_core::logging::init();
    let mut settings = Settings::load();
    settings.system_proxy = false;
    // The proxy unless --mode says otherwise; a mode saved by the app is ignored.
    settings.mode = combinet_core::Mode::Proxy;
    let mut seconds: Option<u64> = None;
    let mut main_link: Option<String> = None;
    let mut backup_link: Option<String> = None;
    let mut speedtest: Option<usize> = None;
    let mut size = TestSize::Mb100;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => settings.port = args.next().unwrap_or_default().parse()?,
            "--system-proxy" => settings.system_proxy = true,
            "--main" => main_link = Some(args.next().unwrap_or_default().to_lowercase()),
            "--backup" => backup_link = Some(args.next().unwrap_or_default().to_lowercase()),
            "--mode" => {
                settings.mode = match args.next().unwrap_or_default().as_str() {
                    "proxy" => combinet_core::Mode::Proxy,
                    "every-app" => combinet_core::Mode::EveryApp,
                    other => anyhow::bail!("--mode must be proxy or every-app, not {other}"),
                }
            }
            "--seconds" => seconds = Some(args.next().unwrap_or_default().parse()?),
            "--speedtest" => speedtest = Some(args.next().unwrap_or_default().parse()?),
            "--size" => {
                size = match args.next().unwrap_or_default().as_str() {
                    "10" => TestSize::Mb10,
                    "100" => TestSize::Mb100,
                    "1000" => TestSize::Gb1,
                    other => anyhow::bail!("--size must be 10, 100 or 1000, not {other}"),
                }
            }
            "--servers" => {
                for (i, s) in SERVERS.iter().enumerate() {
                    println!("{i:>2}  {}  {}", s.label(), s.url(TestSize::Gb1));
                }
                return Ok(());
            }
            "-h" | "--help" => {
                println!("combinet-cli [--mode proxy|every-app] [--port N] [--system-proxy] [--seconds N]");
                println!("combinet-cli --servers | --speedtest N [--size 10|100|1000]");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}"),
        }
    }

    let engine = Engine::start(settings)?;

    if let Some(index) = speedtest {
        let server = *SERVERS.get(index).ok_or_else(|| anyhow::anyhow!("no server {index}"))?;
        // Give the first health check time to finish.
        std::thread::sleep(Duration::from_secs(4));
        engine.start_speed_test(server, size, None);
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let Some(t) = engine.speed_test() else { continue };
            let links: Vec<String> = t
                .links
                .iter()
                .map(|l| {
                    format!(
                        "{} {} ping {} {:?}",
                        l.name,
                        format_mbps(l.bps),
                        l.ping_ms.map(|p| format!("{p}ms")).unwrap_or("-".into()),
                        l.status
                    )
                })
                .collect();
            println!(
                "{:>4.1}s  {}  total {}  [{}]",
                t.elapsed.as_secs_f32(),
                t.server,
                format_mbps(t.total_bps),
                links.join(" | ")
            );
            if !t.running {
                if let Some(e) = t.error {
                    println!("error: {e}");
                }
                return Ok(());
            }
        }
    }
    // --main NAME / --backup NAME: set a link's priority by adapter or Wi-Fi name.
    for (wanted, priority) in [(main_link, combinet_core::Priority::Main), (backup_link, combinet_core::Priority::Backup)] {
        let Some(wanted) = wanted else { continue };
        for l in engine.snapshot().links {
            let names = format!("{} {}", l.name, l.ssid.clone().unwrap_or_default()).to_lowercase();
            if names.contains(&wanted) {
                engine.set_link_priority(&l.id, priority);
            }
        }
    }
    engine.turn_on()?;
    let snap = engine.snapshot();
    match snap.mode {
        combinet_core::Mode::Proxy => println!("Combinet proxy on 127.0.0.1:{} (HTTP + SOCKS5)", snap.port),
        mode => println!("Combinet is on in {} mode", mode.label()),
    }

    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let snap = engine.snapshot();
        println!(
            "-- {} of {} links in use | down {} | up {} | {} connections",
            snap.links_in_use(),
            snap.links.len(),
            format_rate(snap.down_bps),
            format_rate(snap.up_bps),
            snap.connections
        );
        for l in &snap.links {
            let health = match l.health {
                LinkHealth::Checking => "checking".to_string(),
                LinkHealth::Online => format!("online {}ms", l.latency_ms.unwrap_or(0)),
                LinkHealth::Offline => "no internet".to_string(),
                LinkHealth::NotConnected => "not connected".to_string(),
            };
            let name = match (&l.ssid, l.signal) {
                (Some(ssid), Some(sig)) => format!("{} ({ssid}, {sig}%)", l.name),
                _ => l.name.clone(),
            };
            println!(
                "   {:<28} {:<7} {:<12} {:<15} {:<14} down {:>10} up {:>10} conns {:<4} total {} down / {} up  internet IP {}{}",
                name,
                l.priority.label(),
                l.kind.label(),
                l.ipv4.map(|ip| ip.to_string()).unwrap_or_else(|| "-".into()),
                health,
                format_rate(l.down_bps),
                format_rate(l.up_bps),
                l.connections,
                combinet_core::format_bytes(l.total_down as f64),
                combinet_core::format_bytes(l.total_up as f64),
                l.public_ip.as_deref().unwrap_or("?"),
                l.shared_with.as_ref().map(|n| format!("  (same source as {n})")).unwrap_or_default()
            );
        }
        if seconds.is_some_and(|s| started.elapsed().as_secs() >= s) {
            break;
        }
    }
    engine.turn_off()?;
    println!("Combinet is off");
    // Exit now: waiting for the network runtime to wind down can hang after
    // the virtual adapter has been removed.
    std::process::exit(0);
}
