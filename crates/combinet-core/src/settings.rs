use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 8899;

/// How Combinet carries traffic when it is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Local proxy; browsers and apps that follow Windows proxy settings.
    #[default]
    Proxy,
    /// Virtual adapter catches every app; each connection uses the best link.
    EveryApp,
    /// Every packet is spread over all links to your relay server.
    Bonded,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Proxy, Mode::EveryApp, Mode::Bonded];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Proxy => "Browsers",
            Mode::EveryApp => "Every app",
            Mode::Bonded => "Bonded",
        }
    }

    /// Needs the virtual network adapter, which needs administrator rights.
    pub fn needs_admin(self) -> bool {
        !matches!(self, Mode::Proxy)
    }
}

/// How much of the traffic one connection should carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Priority {
    /// Carries most of the traffic.
    Main,
    /// Shares traffic by speed.
    #[default]
    Normal,
    /// Used only while no other connection works, to save its data.
    Backup,
}

impl Priority {
    pub fn label(self) -> &'static str {
        match self {
            Priority::Main => "Main",
            Priority::Normal => "Normal",
            Priority::Backup => "Backup",
        }
    }

    /// The next choice, for a button that cycles through them.
    pub fn next(self) -> Self {
        match self {
            Priority::Normal => Priority::Main,
            Priority::Main => Priority::Backup,
            Priority::Backup => Priority::Normal,
        }
    }

    /// Share of new connections relative to a Normal link.
    pub(crate) fn share(self) -> f64 {
        match self {
            Priority::Main => 3.0,
            Priority::Normal | Priority::Backup => 1.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Local port the combined proxy listens on (127.0.0.1 only).
    pub port: u16,
    /// Adapter ids the user switched off.
    pub disabled_links: Vec<String>,
    /// Adapter ids the user gave a priority other than Normal.
    pub link_priority: std::collections::HashMap<String, Priority>,
    /// Keep each website on one connection for a while (safer for logins).
    pub sticky_sites: bool,
    /// Point Windows proxy settings at Combinet while it is on.
    pub system_proxy: bool,
    pub mode: Mode,
    /// Relay server for bonded mode: "host" or "host:port".
    pub relay_server: String,
    /// Relay key, 64 hex characters.
    pub relay_key: String,
    /// Start Combinet when the user signs in to Windows.
    pub start_with_windows: bool,
    /// When started with Windows, start minimized.
    pub start_minimized: bool,
    /// Always run elevated (via a scheduled task, so without a UAC prompt).
    pub run_as_admin: bool,
    /// Turn on combined internet as soon as Combinet starts.
    pub auto_turn_on: bool,
    /// Closing the window keeps Combinet running in the system tray.
    pub close_to_tray: bool,
    /// Window width and height when it was last used.
    pub window_size: Option<(f32, f32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            disabled_links: Vec::new(),
            link_priority: Default::default(),
            sticky_sites: false,
            system_proxy: true,
            mode: Mode::default(),
            relay_server: String::new(),
            relay_key: String::new(),
            start_with_windows: false,
            start_minimized: true,
            run_as_admin: false,
            auto_turn_on: false,
            close_to_tray: true,
            window_size: None,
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
