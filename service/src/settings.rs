//! The add-on's settings, kept in `settings.json` in the data folder.

use std::path::Path;

use holo_torrentio_catalog::torrentio;
use serde::{Deserialize, Serialize};

/// 500 KB per second.
pub const DEFAULT_UP_BPS: u32 = 500_000;
pub const DEFAULT_BASE: &str = "https://torrentio.strem.fun";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// How much the kept videos may take on disk.
    pub store_limit_bytes: u64,
    /// Bytes per second others may take from us; 0 = no limit.
    pub up_limit_bps: u32,
    /// Torrentio's address with the person's options, e.g. `https://torrentio.strem.fun/qualityfilter=4k`.
    pub torrentio_base: String,
    /// Whether downloading may use mobile data (a metered connection). Off until the person allows it.
    pub mobile_data: bool,
}

impl Default for Settings {
    fn default() -> Self {
        // A phone keeps less than a computer; sharing is limited unless the person lifts it.
        let store = if cfg!(target_os = "android") { 5_000_000_000 } else { 20_000_000_000 };
        Settings { store_limit_bytes: store, up_limit_bps: DEFAULT_UP_BPS, torrentio_base: DEFAULT_BASE.to_string(), mobile_data: false }
    }
}

/// What a `POST /settings` may carry: every field is optional, so a part can be changed.
#[derive(Debug, Default, Deserialize)]
pub struct Change {
    pub store_limit_bytes: Option<u64>,
    pub up_limit_bps: Option<u32>,
    pub torrentio_base: Option<String>,
    pub mobile_data: Option<bool>,
}

impl Settings {
    /// Reads `<dir>/settings.json`; a missing or unreadable file gives the defaults.
    pub fn load(dir: &Path) -> Settings {
        std::fs::read(dir.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let file = dir.join("settings.json");
        let tmp = dir.join("settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, file)
    }

    /// The settings after [change]; nothing is changed when a part is refused.
    pub fn with(&self, change: Change) -> Result<Settings, String> {
        let mut next = self.clone();
        if let Some(v) = change.store_limit_bytes {
            next.store_limit_bytes = v;
        }
        if let Some(v) = change.up_limit_bps {
            next.up_limit_bps = v;
        }
        if let Some(v) = change.mobile_data {
            next.mobile_data = v;
        }
        if let Some(link) = change.torrentio_base {
            // an empty link puts the plain address back
            next.torrentio_base = if link.trim().is_empty() { DEFAULT_BASE.to_string() } else { torrentio::base_from_link(&link)? };
        }
        Ok(next)
    }
}
