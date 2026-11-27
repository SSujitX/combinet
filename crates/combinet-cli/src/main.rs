//! combinet-cli [--port N] [--system-proxy] [--seconds N]
//!
//! Runs the combined proxy without the GUI and prints link status every two
//! seconds. Without --system-proxy, Windows settings are left untouched; point
//! an app at http://127.0.0.1:PORT or socks5://127.0.0.1:PORT yourself.

use std::time::{Duration, Instant};

use combinet_core::{Engine, LinkHealth, Settings, format_rate};

fn main() -> anyhow::Result<()> {
    let mut settings = Settings::load();
    settings.system_proxy = false;
    let mut seconds: Option<u64> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => settings.port = args.next().unwrap_or_default().parse()?,
            "--system-proxy" => settings.system_proxy = true,
            "--seconds" => seconds = Some(args.next().unwrap_or_default().parse()?),
            "-h" | "--help" => {
                println!("combinet-cli [--port N] [--system-proxy] [--seconds N]");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}"),
        }
    }

    let engine = Engine::start(settings)?;
    engine.turn_on()?;
    let snap = engine.snapshot();
    println!("Combinet proxy on 127.0.0.1:{} (HTTP + SOCKS5)", snap.port);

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
            println!(
                "   {:<28} {:<12} {:<15} {:<14} down {:>10} up {:>10} conns {}",
                l.name,
                l.kind.label(),
                l.ipv4.map(|ip| ip.to_string()).unwrap_or_else(|| "-".into()),
                health,
                format_rate(l.down_bps),
                format_rate(l.up_bps),
                l.connections
            );
        }
        if seconds.is_some_and(|s| started.elapsed().as_secs() >= s) {
            break;
        }
    }
    engine.turn_off()?;
    Ok(())
}
