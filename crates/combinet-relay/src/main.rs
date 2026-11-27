//! combinet-relay: the server side of Combinet's bonded mode.
//!
//!   combinet-relay genkey
//!   combinet-relay serve  --key HEX [--listen 0.0.0.0:51877] [--no-nat]
//!   combinet-relay client --key HEX --path DEV=HOST:PORT [--path ...]   (Linux test client)

use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Duration;

use combinet_tunnel::{DEFAULT_RELAY_PORT, Key, ServerConfig};

fn usage() -> ! {
    eprintln!(
        "combinet-relay {}\n\n\
         usage:\n  \
         combinet-relay genkey\n  \
         combinet-relay serve --key HEX [--listen 0.0.0.0:{DEFAULT_RELAY_PORT}] [--no-nat]\n  \
         combinet-relay client --key HEX --path DEV=HOST:PORT [--path DEV=HOST:PORT ...]\n\n\
         The key can also come from the COMBINET_KEY environment variable.",
        env!("CARGO_PKG_VERSION")
    );
    std::process::exit(2)
}

fn main() {
    if std::env::var_os("RUST_LOG").is_none() {
        // SAFETY: single-threaded at this point.
        unsafe { std::env::set_var("RUST_LOG", "info") };
    }
    env_logger::Builder::from_default_env().format_timestamp_secs().init();

    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| usage());
    let rest: Vec<String> = args.collect();

    let mut key = std::env::var("COMBINET_KEY").ok();
    let mut listen: SocketAddr = format!("0.0.0.0:{DEFAULT_RELAY_PORT}").parse().unwrap();
    let mut nat = true;
    let mut paths: Vec<(String, String)> = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--key" => key = it.next().cloned(),
            "--listen" => listen = it.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage()),
            "--no-nat" => nat = false,
            "--path" => {
                let spec = it.next().unwrap_or_else(|| usage());
                let (dev, addr) = spec.split_once('=').unwrap_or_else(|| usage());
                paths.push((dev.to_string(), addr.to_string()));
            }
            "-h" | "--help" => usage(),
            _ => usage(),
        }
    }

    match command.as_str() {
        "genkey" => println!("{}", Key::generate().to_hex()),
        "serve" | "client" => {
            let key = key.as_deref().and_then(Key::from_hex).unwrap_or_else(|| {
                eprintln!("a 64-character hex --key is required (make one with: combinet-relay genkey)");
                std::process::exit(2)
            });
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
            let result = rt.block_on(async move {
                if command == "serve" {
                    let mut config = ServerConfig::new(listen, key);
                    config.nat = nat;
                    combinet_tunnel::server::run(config).await
                } else {
                    run_client(key, paths).await
                }
            });
            if let Err(e) = result {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        _ => usage(),
    }
}

/// Linux test client: bonds the given interfaces and routes everything through
/// the tunnel. Used by the Docker end-to-end test.
async fn run_client(key: Key, specs: Vec<(String, String)>) -> std::io::Result<()> {
    use combinet_tunnel::{BondClient, BondPath, CLIENT_TUN_ADDR, LinkBind, TUNNEL_MTU, TunConfig, device};

    if specs.is_empty() {
        usage();
    }
    let mut paths = Vec::new();
    for (dev, addr) in specs {
        let server = addr
            .to_socket_addrs()?
            .find(|a| a.is_ipv4())
            .ok_or_else(|| std::io::Error::other(format!("cannot resolve {addr}")))?;
        paths.push(BondPath { id: dev.clone(), bind: LinkBind::Device(dev), server });
    }
    let tun = device::create(&TunConfig {
        name: "combinet0".into(),
        address: CLIENT_TUN_ADDR,
        prefix: 24,
        mtu: TUNNEL_MTU,
        wintun_file: None,
    })?;
    #[cfg(target_os = "linux")]
    for net in ["0.0.0.0/1", "128.0.0.0/1"] {
        let ok = std::process::Command::new("ip")
            .args(["route", "replace", net, "dev", "combinet0"])
            .status()?
            .success();
        if !ok {
            return Err(std::io::Error::other(format!("could not route {net} into the tunnel")));
        }
    }
    let client = BondClient::start(&key, tun, None);
    client.set_paths(&paths);
    log::info!("bonding {} links", paths.len());
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        for p in client.stats() {
            log::info!(
                "link {} {} rtt {:?} share {:.1} Mbit/s sent {} received {}",
                p.id,
                if p.alive { "up" } else { "down" },
                p.rtt.map(|r| r.as_millis()),
                p.weight * 8.0 / 1e6,
                p.tx_bytes,
                p.rx_bytes
            );
        }
    }
}
