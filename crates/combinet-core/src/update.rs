//! Updates from GitHub Releases: check, download the installer, verify it
//! against the release's SHA256SUMS, then hand over to it.
//!
//! The installer closes Combinet, replaces the files in place and starts the
//! new version; the downloaded installer is deleted on the next start.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt;

use crate::speedtest::open_get_with_head;

pub const REPO: &str = "SSujitX/combinet";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    installer_url: String,
    installer_name: String,
    sums_url: Option<String>,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub enum UpdateState {
    /// Not checked yet.
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading { release: Release, done: u64, total: u64 },
    /// Downloaded and verified; ready to install.
    Ready { release: Release, path: PathBuf },
    Failed(String),
}

impl UpdateState {
    /// A newer version exists (available, downloading or ready).
    pub fn new_version(&self) -> Option<&str> {
        match self {
            UpdateState::Available(r) | UpdateState::Downloading { release: r, .. } | UpdateState::Ready { release: r, .. } => {
                Some(&r.version)
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Updater {
    state: Arc<Mutex<UpdateState>>,
    runtime: tokio::runtime::Handle,
}

fn download_dir() -> PathBuf {
    std::env::temp_dir().join("combinet-update")
}

impl Updater {
    /// Start background checks. Also removes an installer left by a
    /// previous update.
    pub(crate) fn start(runtime: tokio::runtime::Handle) -> Self {
        let _ = std::fs::remove_dir_all(download_dir());
        let updater = Self { state: Arc::new(Mutex::new(UpdateState::Idle)), runtime };
        let bg = updater.clone();
        updater.runtime.spawn(async move {
            tokio::time::sleep(FIRST_CHECK_AFTER).await;
            loop {
                bg.check_now().await;
                tokio::time::sleep(CHECK_EVERY).await;
            }
        });
        updater
    }

    pub fn state(&self) -> UpdateState {
        self.state.lock().unwrap().clone()
    }

    fn set(&self, state: UpdateState) {
        *self.state.lock().unwrap() = state;
    }

    /// Check now (from the UI).
    pub fn check(&self) {
        let me = self.clone();
        self.runtime.spawn(async move { me.check_now().await });
    }

    async fn check_now(&self) {
        // Never interrupt a download or a ready update.
        if matches!(self.state(), UpdateState::Downloading { .. } | UpdateState::Ready { .. } | UpdateState::Checking) {
            return;
        }
        self.set(UpdateState::Checking);
        let result = latest_release().await;
        self.set(match result {
            Ok(Some(r)) if is_newer(&r.version, CURRENT_VERSION) => {
                log::info!("update available: {}", r.version);
                UpdateState::Available(r)
            }
            Ok(_) => UpdateState::UpToDate,
            Err(e) => {
                log::warn!("update check failed: {e}");
                UpdateState::Failed(format!("Could not check for updates: {e}"))
            }
        });
    }

    /// Download and verify the installer for the available release.
    pub fn download(&self) {
        let UpdateState::Available(release) = self.state() else { return };
        let me = self.clone();
        self.runtime.spawn(async move {
            me.set(UpdateState::Downloading { release: release.clone(), done: 0, total: release.size });
            match me.download_and_verify(&release).await {
                Ok(path) => me.set(UpdateState::Ready { release, path }),
                Err(e) => {
                    log::warn!("update download failed: {e}");
                    me.set(UpdateState::Failed(format!("Download failed: {e}")));
                }
            }
        });
    }

    async fn download_and_verify(&self, release: &Release) -> io::Result<PathBuf> {
        let dir = download_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(&release.installer_name);
        let progress = {
            let me = self.clone();
            let release = release.clone();
            move |done: u64, total: u64| {
                me.set(UpdateState::Downloading { release: release.clone(), done, total });
            }
        };
        let bytes = fetch(&release.installer_url, 512 * 1024 * 1024, Some(&progress)).await?;

        if let Some(sums_url) = &release.sums_url {
            let sums = String::from_utf8_lossy(&fetch(sums_url, 1024 * 1024, None).await?).into_owned();
            let expected = sums
                .lines()
                .find_map(|l| {
                    let (hash, name) = l.split_once(char::is_whitespace)?;
                    (name.trim().trim_start_matches('*') == release.installer_name).then(|| hash.to_lowercase())
                })
                .ok_or_else(|| io::Error::other("the release has no checksum for the installer"))?;
            let actual = sha256_hex(&bytes);
            if actual != expected {
                return Err(io::Error::other("the download is damaged (checksum mismatch)"));
            }
        }
        std::fs::write(&path, &bytes)?;
        Ok(path)
    }

    /// Start the installer. Windows asks for administrator approval unless
    /// Combinet already runs as administrator. The caller should then quit;
    /// the installer starts the new version when it finishes.
    pub fn install(&self) -> anyhow::Result<()> {
        let UpdateState::Ready { path, .. } = self.state() else {
            anyhow::bail!("no update is ready to install");
        };
        crate::elevate::shell_open(&path, "/SILENT /SUPPRESSMSGBOXES /NORESTART")?;
        Ok(())
    }
}

/// "v1.2.3" or "1.2.3" -> (1, 2, 3)
fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

async fn latest_release() -> io::Result<Option<Release>> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = match fetch(&url, 4 * 1024 * 1024, None).await {
        Ok(b) => b,
        Err(e) if e.to_string().contains("HTTP 404") => return Ok(None), // no releases yet
        Err(e) => return Err(e),
    };
    let json: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| io::Error::other(format!("bad reply from GitHub: {e}")))?;
    let tag = json["tag_name"].as_str().unwrap_or_default().to_string();
    let assets = json["assets"].as_array().cloned().unwrap_or_default();
    let asset = |pred: &dyn Fn(&str) -> bool| {
        assets.iter().find(|a| pred(a["name"].as_str().unwrap_or_default())).cloned()
    };
    let Some(installer) = asset(&|n| n.ends_with("-setup-x64.exe")) else {
        return Ok(None);
    };
    let sums = asset(&|n| n == "SHA256SUMS");
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        notes: json["body"].as_str().unwrap_or_default().to_string(),
        installer_url: installer["browser_download_url"].as_str().unwrap_or_default().to_string(),
        installer_name: installer["name"].as_str().unwrap_or_default().to_string(),
        sums_url: sums.and_then(|s| s["browser_download_url"].as_str().map(str::to_string)),
        size: installer["size"].as_u64().unwrap_or(0),
    }))
}

/// GET a URL fully into memory (follows redirects, handles chunked bodies).
async fn fetch(url: &str, limit: usize, progress: Option<&(dyn Fn(u64, u64) + Sync)>) -> io::Result<Vec<u8>> {
    let (mut conn, early, _, head) = tokio::time::timeout(Duration::from_secs(30), open_get_with_head(url, None))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no answer from the server"))??;
    let header = |name: &str| {
        head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
        })
    };
    let chunked = header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
    let total = header("content-length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);

    let mut raw = early;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(60), conn.read(&mut buf))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "download stalled"))??;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        if raw.len() > limit {
            return Err(io::Error::other("response too large"));
        }
        if let Some(p) = progress {
            p(raw.len() as u64, total);
        }
        if !chunked && total > 0 && raw.len() as u64 >= total {
            break;
        }
    }
    if chunked { dechunk(&raw) } else { Ok(raw) }
}

fn dechunk(mut data: &[u8]) -> io::Result<Vec<u8>> {
    let bad = || io::Error::other("bad chunked response");
    let mut out = Vec::with_capacity(data.len());
    loop {
        let line_end = data.windows(2).position(|w| w == b"\r\n").ok_or_else(bad)?;
        let size_text = std::str::from_utf8(&data[..line_end]).map_err(|_| bad())?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).map_err(|_| bad())?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size + 2 {
            return Err(bad());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.1.3", "0.1.2"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.2", "0.1.2"));
        assert!(!is_newer("0.1.1", "0.1.2"));
        assert!(!is_newer("garbage", "0.1.2"));
    }

    #[test]
    fn chunked() {
        assert_eq!(dechunk(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n").unwrap(), b"hello world");
    }

    #[test]
    fn sha() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
