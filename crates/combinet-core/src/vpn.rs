//! The Combinet virtual network adapter on Windows and the routes that send
//! every app's IPv4 traffic into it.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use combinet_tunnel::{AsyncDevice, CLIENT_TUN_ADDR, RELAY_TUN_ADDR, TUNNEL_MTU, TunConfig, device};

pub const ADAPTER_NAME: &str = "Combinet";
/// Resolver the adapter hands to Windows while it is up.
const DNS_SERVER: &str = "1.1.1.1";

/// While this lives, IPv4 traffic goes into the adapter. Dropping it removes
/// the adapter, and Windows removes its routes and DNS with it.
pub(crate) struct Tunnel {
    pub device: Arc<AsyncDevice>,
}

pub(crate) fn open() -> Result<Tunnel> {
    let wintun = wintun_path()?;
    let device = device::create(&TunConfig {
        name: ADAPTER_NAME.into(),
        address: CLIENT_TUN_ADDR,
        prefix: 24,
        mtu: TUNNEL_MTU,
        wintun_file: Some(wintun),
    })
    .context("could not create the Combinet network adapter (administrator rights are needed)")?;

    // Two half-routes win over every default route without replacing them,
    // so Windows' own routes come back untouched when the adapter goes away.
    let gateway = RELAY_TUN_ADDR.to_string();
    for prefix in ["0.0.0.0/1", "128.0.0.0/1"] {
        netsh(&[
            "interface", "ipv4", "add", "route",
            &format!("prefix={prefix}"),
            &format!("interface={ADAPTER_NAME}"),
            &format!("nexthop={gateway}"),
            "metric=1", "store=active",
        ])
        .with_context(|| format!("could not route {prefix} into the tunnel"))?;
    }
    if let Err(e) = netsh(&[
        "interface", "ipv4", "set", "dnsservers",
        &format!("name={ADAPTER_NAME}"),
        "source=static", &format!("address={DNS_SERVER}"),
        "register=none", "validate=no",
    ]) {
        log::warn!("could not set tunnel DNS: {e:#}");
    }
    Ok(Tunnel { device })
}

fn netsh(args: &[&str]) -> Result<()> {
    let mut cmd = std::process::Command::new("netsh");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().context("could not run netsh")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(if out.stdout.is_empty() { &out.stderr } else { &out.stdout });
        anyhow::bail!("netsh {}: {}", args.join(" "), text.trim());
    }
    Ok(())
}

/// wintun.dll: next to the exe, or the copy built into Combinet.
fn wintun_path() -> Result<String> {
    let exe_dir = std::env::current_exe()?.parent().map(|p| p.to_path_buf());
    if let Some(dir) = exe_dir {
        let local = dir.join("wintun.dll");
        if local.exists() {
            return Ok(local.to_string_lossy().into_owned());
        }
    }
    #[cfg(has_wintun)]
    {
        static DLL: &[u8] = include_bytes!(env!("COMBINET_WINTUN_DLL"));
        let dir = crate::settings::config_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("wintun.dll");
        let current = std::fs::read(&path).ok();
        if current.as_deref() != Some(DLL) {
            std::fs::write(&path, DLL).context("could not write wintun.dll")?;
        }
        return Ok(path.to_string_lossy().into_owned());
    }
    #[allow(unreachable_code)]
    {
        anyhow::bail!("wintun.dll was not found next to Combinet.exe")
    }
}
