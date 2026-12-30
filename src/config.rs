use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    Ask,
    MinimizeToTray,
    Quit,
}

impl Default for CloseAction {
    fn default() -> Self {
        Self::Ask
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub download_dir: PathBuf,
    /// Download speed limit in KiB/s (0 = unlimited).
    pub download_limit_kib: u32,
    /// Upload speed limit in KiB/s (0 = unlimited).
    pub upload_limit_kib: u32,
    /// Turtle mode (Alt Speed) download limit in KiB/s.
    pub alt_download_limit_kib: u32,
    /// Turtle mode (Alt Speed) upload limit in KiB/s.
    pub alt_upload_limit_kib: u32,
    pub alt_speed_enabled: bool,
    pub listen_port: u16,
    pub enable_dht: bool,
    pub enable_upnp: bool,
    pub close_action: CloseAction,
    pub window_width: u32,
    pub window_height: u32,
    pub show_inspector: bool,
    /// Corners, spacing, text size and motion.
    #[serde(deserialize_with = "crate::look::lenient")]
    pub look: crate::look::LookConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            download_limit_kib: 0,
            upload_limit_kib: 0,
            alt_download_limit_kib: 512,
            alt_upload_limit_kib: 128,
            alt_speed_enabled: false,
            listen_port: 0,
            enable_dht: true,
            enable_upnp: true,
            close_action: CloseAction::Ask,
            window_width: 980,
            window_height: 640,
            show_inspector: false,
            look: Default::default(),
        }
    }
}

impl AppConfig {
    pub fn effective_download_bps(&self) -> Option<std::num::NonZeroU32> {
        let kib = if self.alt_speed_enabled {
            self.alt_download_limit_kib
        } else {
            self.download_limit_kib
        };
        std::num::NonZeroU32::new(kib.saturating_mul(1024))
    }

    pub fn effective_upload_bps(&self) -> Option<std::num::NonZeroU32> {
        let kib = if self.alt_speed_enabled {
            self.alt_upload_limit_kib
        } else {
            self.upload_limit_kib
        };
        std::num::NonZeroU32::new(kib.saturating_mul(1024))
    }

    pub fn load(config_dir: &Path) -> Self {
        let path = config_dir.join("config.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_else(|e| {
            // It's written anew when the program ends, so what was there is kept.
            let kept = config_dir.join("config.json.bad");
            let _ = std::fs::copy(&path, &kept);
            eprintln!("{}: {e}，已使用默认设置，原文件另存为 {}", path.display(), kept.display());
            Self::default()
        })
    }

    pub fn save(&self, config_dir: &Path) {
        let _ = std::fs::create_dir_all(config_dir);
        let path = config_dir.join("config.json");
        let tmp = config_dir.join("config.json.tmp");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}

pub fn config_dir(override_dir: Option<&Path>) -> PathBuf {
    if let Some(d) = override_dir {
        return d.to_path_buf();
    }
    if let Some(d) = std::env::var_os("SRSTORRENT_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("srstorrent")
}

pub fn data_dir(override_dir: Option<&Path>) -> PathBuf {
    if let Some(d) = override_dir {
        return d.join("data");
    }
    if let Some(d) = std::env::var_os("SRSTORRENT_DATA_DIR") {
        return PathBuf::from(d);
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("srstorrent")
}

pub fn socket_path(override_dir: Option<&Path>) -> PathBuf {
    if let Some(d) = override_dir {
        return d.join("srstorrent.sock");
    }
    if let Some(d) = std::env::var_os("SRSTORRENT_SOCKET") {
        return PathBuf::from(d);
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("srstorrent.sock")
}

pub fn default_download_dir() -> PathBuf {
    // Parse ~/.config/user-dirs.dirs for XDG_DOWNLOAD_DIR first
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let user_dirs = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("user-dirs.dirs");
    if let Ok(text) = std::fs::read_to_string(user_dirs) {
        for line in text.lines() {
            let line = line.trim();
            if let Some(val) = line.strip_prefix("XDG_DOWNLOAD_DIR=") {
                let val = val.trim().trim_matches('"');
                if let Some(rel) = val.strip_prefix("$HOME/") {
                    return home.join(rel);
                } else if val.starts_with('/') {
                    return PathBuf::from(val);
                }
            }
        }
    }
    home.join("Downloads")
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_speed(bps: u64) -> String {
    if bps == 0 {
        return "0 B/s".into();
    }
    format!("{}/s", format_bytes(bps))
}

pub fn format_eta(secs: Option<u64>) -> String {
    let Some(s) = secs else {
        return "∞".into();
    };
    if s >= 86400 * 99 {
        return "∞".into();
    }
    let d = s / 86400;
    let h = (s % 86400) / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if d > 0 {
        format!("{d}天 {h}时")
    } else if h > 0 {
        format!("{h}时 {m}分")
    } else if m > 0 {
        format!("{m}分 {sec}秒")
    } else {
        format!("{sec}秒")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes_and_eta() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_speed(0), "0 B/s");
        assert_eq!(format_eta(None), "∞");
        assert_eq!(format_eta(Some(65)), "1分 5秒");
        assert_eq!(format_eta(Some(3661)), "1时 1分");
    }

    #[test]
    fn effective_limits_respect_alt_mode() {
        let mut cfg = AppConfig::default();
        cfg.download_limit_kib = 0;
        cfg.alt_download_limit_kib = 500;
        assert_eq!(cfg.effective_download_bps(), None);
        cfg.alt_speed_enabled = true;
        assert_eq!(cfg.effective_download_bps().map(|n| n.get()), Some(500 * 1024));
    }
}

