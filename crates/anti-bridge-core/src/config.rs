use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};

use crate::models::WorkspaceRoot;

pub const BRIDGE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub host_name: String,
    pub adapter: String,
    pub workspaces: Vec<String>,
    pub tls_cert_path: String,
    pub tls_key_path: String,
    pub allow_skip_permissions: bool,
    pub start_minimized: bool,
    pub auto_start_bridge: bool,
    pub launch_at_login: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let cwd = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .into_owned();
        Self {
            host: "0.0.0.0".to_string(),
            port: 8787,
            host_name: current_hostname(),
            adapter: "auto".to_string(),
            workspaces: vec![cwd],
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            allow_skip_permissions: false,
            start_minimized: false,
            auto_start_bridge: true,
            launch_at_login: false,
        }
    }
}

impl AppConfig {
    pub fn sanitized(mut self) -> Self {
        let defaults = Self::default();
        self.host = self.host.trim().to_string();
        if self.host.is_empty() {
            self.host = defaults.host;
        }
        self.host_name = self.host_name.trim().to_string();
        if self.host_name.is_empty() {
            self.host_name = defaults.host_name;
        }
        if !matches!(self.adapter.as_str(), "auto" | "agy" | "mock") {
            self.adapter = "auto".to_string();
        }
        let mut seen = HashSet::new();
        self.workspaces = self
            .workspaces
            .into_iter()
            .map(|w| w.trim().to_string())
            .filter(|w| !w.is_empty() && seen.insert(w.clone()))
            .collect();
        if self.workspaces.is_empty() {
            self.workspaces = defaults.workspaces;
        }
        self.tls_cert_path = self.tls_cert_path.trim().to_string();
        self.tls_key_path = self.tls_key_path.trim().to_string();
        self
    }
}

pub fn current_hostname() -> String {
    if let Ok(h) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        let trimmed = h.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(content) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "antigravity-host".to_string()
}

pub fn default_app_data_dir_for(
    target_os: &str,
    antibridge_home: Option<&str>,
    appdata: Option<&str>,
    xdg_config_home: Option<&str>,
    home_dir: &Path,
) -> PathBuf {
    if let Some(custom) = antibridge_home {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    match target_os {
        "windows" => {
            if let Some(ad) = appdata {
                if !ad.trim().is_empty() {
                    return PathBuf::from(ad).join("AntiBridge");
                }
            }
            home_dir.join("AppData").join("Roaming").join("AntiBridge")
        }
        "macos" => home_dir
            .join("Library")
            .join("Application Support")
            .join("AntiBridge"),
        _ => {
            if let Some(xdg) = xdg_config_home {
                if !xdg.trim().is_empty() {
                    return PathBuf::from(xdg).join("antibridge");
                }
            }
            home_dir.join(".config").join("antibridge")
        }
    }
}

pub fn default_app_data_dir() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let custom = std::env::var("ANTIBRIDGE_HOME").ok();
    let appdata = std::env::var("APPDATA").ok();
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    default_app_data_dir_for(
        std::env::consts::OS,
        custom.as_deref(),
        appdata.as_deref(),
        xdg.as_deref(),
        &home,
    )
}

pub fn load_app_config(state_dir: &Path) -> (PathBuf, AppConfig) {
    let config_file = state_dir.join("config.json");
    match std::fs::read_to_string(&config_file) {
        Ok(raw) => match serde_json::from_str::<AppConfig>(&raw) {
            Ok(parsed) => (config_file, parsed.sanitized()),
            Err(_) => (config_file, AppConfig::default()),
        },
        Err(_) => (config_file, AppConfig::default()),
    }
}

pub fn save_app_config(state_dir: &Path, config: AppConfig) -> std::io::Result<(PathBuf, AppConfig)> {
    let clean = config.sanitized();
    std::fs::create_dir_all(state_dir)?;
    let config_file = state_dir.join("config.json");
    let tmp = state_dir.join(format!("config.json.tmp.{}", std::process::id()));
    let json = serde_json::to_string_pretty(&clean).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, format!("{json}\n"))?;
    set_private_permissions(&tmp);
    std::fs::rename(&tmp, &config_file)?;
    Ok((config_file, clean))
}

#[cfg(unix)]
pub fn set_private_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
pub fn set_private_permissions(_path: &Path) {}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn generate_pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(9);
    for (idx, b) in bytes.iter().enumerate() {
        if idx == 4 {
            out.push('-');
        }
        out.push(ALPHABET[(*b as usize) % ALPHABET.len()] as char);
    }
    out
}

pub fn load_or_create_token(state_dir: &Path, explicit: Option<&str>) -> std::io::Result<String> {
    if let Some(tok) = explicit {
        let trimmed = tok.trim();
        if trimmed.len() >= 16 {
            return Ok(trimmed.to_string());
        }
    }
    std::fs::create_dir_all(state_dir)?;
    let token_file = state_dir.join("bridge-token");
    if let Ok(existing) = std::fs::read_to_string(&token_file) {
        let trimmed = existing.trim();
        if trimmed.len() >= 16 {
            return Ok(trimmed.to_string());
        }
    }
    let fresh = generate_token();
    std::fs::write(&token_file, format!("{fresh}\n"))?;
    set_private_permissions(&token_file);
    Ok(fresh)
}

pub fn detect_advertise_host(bind_host: &str) -> String {
    if !bind_host.is_empty() && bind_host != "0.0.0.0" && bind_host != "::" {
        return bind_host.to_string();
    }
    // Probe Tailscale MagicDNS route first (no packets sent), then general LAN route
    for probe in ["100.100.100.100:53", "1.1.1.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(local) = sock.local_addr() {
                    let ip = local.ip();
                    if !ip.is_loopback() && ip.is_ipv4() {
                        return ip.to_string();
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

pub fn normalize_workspaces(raw_paths: &[String]) -> Vec<WorkspaceRoot> {
    let fallback_cwd = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .to_string_lossy()
        .into_owned();
    let candidates: Vec<String> = if raw_paths.is_empty() {
        vec![fallback_cwd]
    } else {
        raw_paths.to_vec()
    };

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(canonical) = std::fs::canonicalize(trimmed) else {
            continue;
        };
        if !canonical.is_dir() {
            continue;
        }
        let path_str = canonical.to_string_lossy().into_owned();
        let dedupe_key = if cfg!(windows) {
            path_str.to_lowercase()
        } else {
            path_str.clone()
        };
        if !seen.insert(dedupe_key.clone()) {
            continue;
        }
        let mut hasher = Sha256::new();
        hasher.update(dedupe_key.as_bytes());
        let id = hex::encode(hasher.finalize())[..12].to_string();
        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path_str.clone());
        out.push(WorkspaceRoot {
            id,
            name,
            path: path_str,
        });
    }
    out
}

pub fn build_pairing_uri(
    base_url: &str,
    code: &str,
    host_name: &str,
    fingerprint: Option<&str>,
) -> String {
    let mut uri = format!(
        "antiremote://pair?url={}&code={}&name={}",
        urlencoding::encode(base_url),
        urlencoding::encode(code),
        urlencoding::encode(host_name)
    );
    if let Some(fp) = fingerprint {
        if !fp.is_empty() {
            uri.push_str("&fp=");
            uri.push_str(&urlencoding::encode(fp));
        }
    }
    uri
}
