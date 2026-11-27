//! Points Windows' proxy settings (used by browsers and most apps) at Combinet,
//! and puts the user's original settings back when it turns off.
//!
//! The original values are saved to `%APPDATA%\Combinet\proxy-backup.json`
//! before anything changes, so they can be restored even after a crash.

use anyhow::Result;

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;

    use anyhow::{Context as _, Result};
    use serde::{Deserialize, Serialize};
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    /// Local and private addresses never go through the proxy.
    const BYPASS: &str = "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;\
172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;\
172.31.*;192.168.*;169.254.*;<local>";

    #[derive(Serialize, Deserialize, Default)]
    struct Backup {
        proxy_enable: Option<u32>,
        proxy_server: Option<String>,
        proxy_override: Option<String>,
        auto_config_url: Option<String>,
    }

    fn backup_path() -> PathBuf {
        crate::settings::config_dir().join("proxy-backup.json")
    }

    fn open(write: bool) -> Result<RegKey> {
        let flags = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(KEY, flags)
            .context("could not open Windows Internet Settings")
    }

    pub fn enable(port: u16) -> Result<()> {
        let key = open(true)?;
        let path = backup_path();
        // Keep the first backup: if one exists, it holds the user's real settings.
        if !path.exists() {
            let backup = Backup {
                proxy_enable: key.get_value("ProxyEnable").ok(),
                proxy_server: key.get_value("ProxyServer").ok(),
                proxy_override: key.get_value("ProxyOverride").ok(),
                auto_config_url: key.get_value("AutoConfigURL").ok(),
            };
            std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
            std::fs::write(&path, serde_json::to_string_pretty(&backup)?)
                .context("could not save the current proxy settings")?;
        }
        key.set_value("ProxyEnable", &1u32)?;
        key.set_value("ProxyServer", &format!("127.0.0.1:{port}"))?;
        key.set_value("ProxyOverride", &BYPASS)?;
        // A PAC script would take priority over the manual proxy.
        let _ = key.delete_value("AutoConfigURL");
        notify();
        Ok(())
    }

    pub fn disable() -> Result<()> {
        let path = backup_path();
        let backup: Backup = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let key = open(true)?;
        key.set_value("ProxyEnable", &backup.proxy_enable.unwrap_or(0))?;
        restore_string(&key, "ProxyServer", backup.proxy_server)?;
        restore_string(&key, "ProxyOverride", backup.proxy_override)?;
        restore_string(&key, "AutoConfigURL", backup.auto_config_url)?;
        let _ = std::fs::remove_file(&path);
        notify();
        Ok(())
    }

    fn restore_string(key: &RegKey, name: &str, value: Option<String>) -> Result<()> {
        match value {
            Some(v) => key.set_value(name, &v)?,
            None => {
                let _ = key.delete_value(name);
            }
        }
        Ok(())
    }

    pub fn left_on() -> bool {
        backup_path().exists()
    }

    /// Tell running apps that the proxy settings changed.
    fn notify() {
        use windows_sys::Win32::Networking::WinInet::{
            INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
        };
        unsafe {
            InternetSetOptionW(
                std::ptr::null_mut(),
                INTERNET_OPTION_SETTINGS_CHANGED,
                std::ptr::null_mut(),
                0,
            );
            InternetSetOptionW(std::ptr::null_mut(), INTERNET_OPTION_REFRESH, std::ptr::null_mut(), 0);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::Result;
    pub fn enable(_port: u16) -> Result<()> {
        anyhow::bail!("setting the system proxy is only supported on Windows")
    }
    pub fn disable() -> Result<()> {
        Ok(())
    }
    pub fn left_on() -> bool {
        false
    }
}

pub fn enable(port: u16) -> Result<()> {
    imp::enable(port)
}

pub fn disable() -> Result<()> {
    imp::disable()
}

/// Restore the user's proxy settings if a previous run did not get to.
pub fn restore_if_left_on() -> Result<()> {
    if imp::left_on() { imp::disable() } else { Ok(()) }
}
