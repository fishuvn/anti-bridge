use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::config::set_private_permissions;
use crate::models::{MCPServerSummary, RemoteSettings, RemoteSettingsPatch, WorkspaceRoot};
use crate::security::ApiError;

pub const ALLOWED_PERMISSION_MODES: &[&str] = &["ask", "allow-read", "strict"];
pub const ALLOWED_MODEL_PROVIDERS: &[&str] = &[
    "gemini",
    "vertex",
    "openai-compatible",
    "anthropic",
    "default",
];

pub fn default_agy_settings_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".gemini")
        .join("antigravity-cli")
        .join("settings.json")
}

fn read_json_object(path: &Path) -> Option<serde_json::Map<String, serde_json::Value>> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.as_object().cloned()
}

pub fn inspect_mcp_servers(
    workspaces: &[WorkspaceRoot],
    explicit_mcp_path: Option<&Path>,
) -> Vec<MCPServerSummary> {
    let mut candidates = Vec::new();
    if let Some(p) = explicit_mcp_path {
        candidates.push(p.to_path_buf());
    }
    for ws in workspaces {
        candidates.push(Path::new(&ws.path).join("mcp_config.json"));
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".gemini").join("antigravity").join("mcp_config.json"));
    }

    let mut seen = HashSet::new();
    let mut servers = Vec::new();

    for candidate in candidates {
        let Some(root) = read_json_object(&candidate) else {
            continue;
        };
        let Some(map) = root.get("mcpServers").and_then(|v| v.as_object()) else {
            continue;
        };
        for (name, cfg_val) in map {
            if seen.contains(name) {
                continue;
            }
            let Some(cfg) = cfg_val.as_object() else {
                continue;
            };
            seen.insert(name.clone());
            let server_url = cfg.get("serverUrl").and_then(|v| v.as_str());
            let url = cfg.get("url").and_then(|v| v.as_str());
            let transport = if server_url.is_some() || url.is_some() {
                "http-sse"
            } else {
                "stdio"
            };
            let target = server_url
                .or(url)
                .or_else(|| cfg.get("command").and_then(|v| v.as_str()))
                .unwrap_or("configured")
                .to_string();
            let enabled = cfg.get("disabled").and_then(|v| v.as_bool()) != Some(true);
            servers.push(MCPServerSummary {
                name: name.clone(),
                transport: transport.to_string(),
                target,
                enabled,
            });
        }
    }
    servers
}

pub fn read_remote_settings(
    settings_path: Option<&Path>,
    workspaces: &[WorkspaceRoot],
    mcp_config_path: Option<&Path>,
) -> RemoteSettings {
    let resolved = settings_path
        .map(PathBuf::from)
        .unwrap_or_else(default_agy_settings_path);
    let raw = read_json_object(&resolved).unwrap_or_default();
    let model_provider = raw
        .get("modelProvider")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("gemini")
        .to_string();
    let permission_mode = raw
        .get("permissionMode")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("ask")
        .to_string();
    let trusted_workspaces = raw
        .get("trustedWorkspaces")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| workspaces.iter().map(|w| w.path.clone()).collect());

    RemoteSettings {
        model_provider,
        permission_mode,
        trusted_workspaces,
        mcp_servers: inspect_mcp_servers(workspaces, mcp_config_path),
        config_path: resolved.to_string_lossy().into_owned(),
    }
}

pub fn update_remote_settings(
    settings_path: Option<&Path>,
    patch: RemoteSettingsPatch,
    workspaces: &[WorkspaceRoot],
    mcp_config_path: Option<&Path>,
) -> Result<RemoteSettings, ApiError> {
    let resolved = settings_path
        .map(PathBuf::from)
        .unwrap_or_else(default_agy_settings_path);
    let mut existing = read_json_object(&resolved).unwrap_or_default();

    if let Some(mp) = patch.model_provider {
        if !ALLOWED_MODEL_PROVIDERS.contains(&mp.as_str()) {
            return Err(ApiError::bad_request(format!(
                "Invalid modelProvider. Allowed: {}",
                ALLOWED_MODEL_PROVIDERS.join(", ")
            )));
        }
        existing.insert("modelProvider".to_string(), serde_json::Value::String(mp));
    }

    if let Some(pm) = patch.permission_mode {
        if !ALLOWED_PERMISSION_MODES.contains(&pm.as_str()) {
            return Err(ApiError::bad_request(format!(
                "Invalid permissionMode. Allowed: {}",
                ALLOWED_PERMISSION_MODES.join(", ")
            )));
        }
        existing.insert("permissionMode".to_string(), serde_json::Value::String(pm));
    }

    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent).map_err(|_| ApiError::internal("Failed to create settings directory"))?;
    }
    let tmp = resolved.with_extension(format!("json.tmp.{}", std::process::id()));
    let json = serde_json::to_string_pretty(&serde_json::Value::Object(existing))
        .map_err(|_| ApiError::internal("Failed to serialize settings"))?;
    std::fs::write(&tmp, format!("{json}\n")).map_err(|_| ApiError::internal("Failed to write settings"))?;
    set_private_permissions(&tmp);
    std::fs::rename(&tmp, &resolved).map_err(|_| ApiError::internal("Failed to commit settings file"))?;

    Ok(read_remote_settings(Some(&resolved), workspaces, mcp_config_path))
}
