use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 8899;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Local port the combined proxy listens on (127.0.0.1 only).
    pub port: u16,
    /// Adapter ids the user switched off.
    pub disabled_links: Vec<String>,
    /// Keep each website on one connection for a while (safer for logins).
    pub sticky_sites: bool,
    /// Point Windows proxy settings at Combinet while it is on.
    pub system_proxy: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            disabled_links: Vec::new(),
            sticky_sites: false,
            system_proxy: true,
        }
    }
}

/// `%APPDATA%\Combinet` on Windows.
pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Combinet")
}

impl Settings {
    pub fn load() -> Self {
        let path = config_dir().join("settings.json");
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let dir = config_dir();
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Ok(text) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(dir.join("settings.json"), text);
            }
        }
    }
}
