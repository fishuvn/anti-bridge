use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::config::set_private_permissions;
use crate::models::{
    MCPServerSummary, ModelOption, RemoteSettings, RemoteSettingsPatch, WorkspaceRoot,
};
use crate::security::ApiError;

pub const ALLOWED_AGENT_MODES: &[&str] = &["default", "plan", "accept-edits", "auto"];
pub const LEGACY_PERMISSION_MODES: &[&str] = &["ask", "allow-read", "strict"];
pub const LEGACY_MODEL_PROVIDERS: &[&str] = &[
    "gemini",
    "vertex",
    "openai-compatible",
    "anthropic",
    "default",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeOverrides {
    #[serde(default = "default_inherit")]
    pub selected_model: String,
    #[serde(default = "default_inherit")]
    pub agent_mode: String,
    #[serde(default)]
    pub legacy_model_provider: Option<String>,
    #[serde(default)]
    pub legacy_permission_mode: Option<String>,
}

fn default_inherit() -> String {
    "default".to_string()
}

impl Default for BridgeOverrides {
    fn default() -> Self {
        Self {
            selected_model: "default".to_string(),
            agent_mode: "default".to_string(),
            legacy_model_provider: None,
            legacy_permission_mode: None,
        }
    }
}

pub fn default_agy_settings_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".gemini")
        .join("antigravity-cli")
        .join("settings.json")
}

fn overrides_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join("bridge-overrides.json")
}

pub fn load_bridge_overrides(state_dir: &Path) -> BridgeOverrides {
    let path = overrides_file_path(state_dir);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<BridgeOverrides>(&raw).ok())
        .unwrap_or_default()
}

fn save_bridge_overrides(state_dir: &Path, overrides: &BridgeOverrides) -> Result<(), ApiError> {
    std::fs::create_dir_all(state_dir)
        .map_err(|_| ApiError::internal("Failed to create bridge state directory"))?;
    let path = overrides_file_path(state_dir);
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let json = serde_json::to_string_pretty(overrides)
        .map_err(|_| ApiError::internal("Failed to serialize bridge overrides"))?;
    std::fs::write(&tmp, format!("{json}\n"))
        .map_err(|_| ApiError::internal("Failed to write bridge overrides"))?;
    set_private_permissions(&tmp);
    std::fs::rename(&tmp, &path)
        .map_err(|_| ApiError::internal("Failed to commit bridge overrides"))?;
    Ok(())
}

/// Returns `(model_flag, mode_flag)` to pass per-invocation to `agy --model ... --mode ...`.
/// Never passes `--model` or `--mode` when set to `"default"` so the CLI's own config stays authoritative.
pub fn effective_cli_overrides(state_dir: &Path) -> (Option<String>, Option<String>) {
    let ov = load_bridge_overrides(state_dir);
    let model = {
        let m = ov.selected_model.trim();
        if m.is_empty() || m == "default" || LEGACY_MODEL_PROVIDERS.contains(&m) {
            None
        } else {
            Some(m.to_string())
        }
    };
    let mode = {
        let m = ov.agent_mode.trim();
        if matches!(m, "plan" | "accept-edits" | "auto") {
            Some(m.to_string())
        } else {
            None
        }
    };
    (model, mode)
}

fn is_valid_model_id(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 120 || s.starts_with('-') {
        return false;
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'/'))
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
        candidates.push(home.join(".gemini").join("config").join("mcp_config.json"));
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

/// Strictly read-only inspection of `~/.gemini/antigravity-cli/settings.json` combined with
/// AntiBridge's own per-run override state in `state_dir/bridge-overrides.json`.
pub fn read_remote_settings(
    state_dir: &Path,
    settings_path: Option<&Path>,
    workspaces: &[WorkspaceRoot],
    mcp_config_path: Option<&Path>,
    available_models: &[ModelOption],
) -> RemoteSettings {
    let resolved = settings_path
        .map(PathBuf::from)
        .unwrap_or_else(default_agy_settings_path);
    let raw = read_json_object(&resolved).unwrap_or_default();
    let overrides = load_bridge_overrides(state_dir);

    let cli_default_model = raw
        .get("model")
        .and_then(|v| v.as_str())
        .or_else(|| {
            raw.get("model")
                .and_then(|v| v.as_object())
                .and_then(|m| m.get("name"))
                .and_then(|v| v.as_str())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let cli_agent_mode = raw
        .get("agentMode")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let trusted_workspaces = raw
        .get("trustedWorkspaces")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| workspaces.iter().map(|w| w.path.clone()).collect());

    let selected_model = if overrides.selected_model.trim().is_empty() {
        "default".to_string()
    } else {
        overrides.selected_model.clone()
    };

    let agent_mode = if overrides.agent_mode.trim().is_empty() {
        "default".to_string()
    } else {
        overrides.agent_mode.clone()
    };

    // Keep legacy fields populated cleanly so v1.0/v1.1 iOS clients continue decoding without drift.
    let model_provider = if let Some(ref legacy) = overrides.legacy_model_provider {
        legacy.clone()
    } else if selected_model != "default" {
        selected_model.clone()
    } else if let Some(ref cli_m) = cli_default_model {
        cli_m.clone()
    } else {
        "default".to_string()
    };

    let permission_mode = if let Some(ref legacy) = overrides.legacy_permission_mode {
        legacy.clone()
    } else if agent_mode != "default" {
        agent_mode.clone()
    } else if let Some(ref cli_mode) = cli_agent_mode {
        cli_mode.clone()
    } else {
        "default".to_string()
    };

    RemoteSettings {
        model_provider,
        permission_mode,
        selected_model,
        cli_default_model,
        available_models: available_models.to_vec(),
        agent_mode,
        cli_agent_mode,
        read_only_cli_config: true,
        trusted_workspaces,
        mcp_servers: inspect_mcp_servers(workspaces, mcp_config_path),
        config_path: resolved.to_string_lossy().into_owned(),
    }
}

/// Updates ONLY AntiBridge's own `state_dir/bridge-overrides.json`.
/// Never modifies or overwrites `~/.gemini/antigravity-cli/settings.json`!
pub fn update_remote_settings(
    state_dir: &Path,
    settings_path: Option<&Path>,
    patch: RemoteSettingsPatch,
    workspaces: &[WorkspaceRoot],
    mcp_config_path: Option<&Path>,
    available_models: &[ModelOption],
) -> Result<RemoteSettings, ApiError> {
    let mut overrides = load_bridge_overrides(state_dir);

    if let Some(model) = patch.selected_model {
        let trimmed = model.trim().to_string();
        if trimmed != "default" && !is_valid_model_id(&trimmed) {
            return Err(ApiError::bad_request(
                "Invalid selectedModel. Use \"default\" or a valid model ID.",
            ));
        }
        overrides.selected_model = trimmed;
        overrides.legacy_model_provider = None;
    } else if let Some(mp) = patch.model_provider {
        let trimmed = mp.trim().to_string();
        if !LEGACY_MODEL_PROVIDERS.contains(&trimmed.as_str()) && !is_valid_model_id(&trimmed) {
            return Err(ApiError::bad_request(format!(
                "Invalid modelProvider. Allowed: {}",
                LEGACY_MODEL_PROVIDERS.join(", ")
            )));
        }
        if LEGACY_MODEL_PROVIDERS.contains(&trimmed.as_str()) {
            overrides.legacy_model_provider = Some(trimmed);
            // Do not hijack real `agy --model` with legacy provider labels like "gemini"/"vertex".
            overrides.selected_model = "default".to_string();
        } else {
            overrides.selected_model = trimmed;
            overrides.legacy_model_provider = None;
        }
    }

    if let Some(mode) = patch.agent_mode {
        let trimmed = mode.trim().to_string();
        if !ALLOWED_AGENT_MODES.contains(&trimmed.as_str()) {
            return Err(ApiError::bad_request(format!(
                "Invalid agentMode. Allowed: {}",
                ALLOWED_AGENT_MODES.join(", ")
            )));
        }
        overrides.agent_mode = trimmed;
        overrides.legacy_permission_mode = None;
    } else if let Some(pm) = patch.permission_mode {
        let trimmed = pm.trim().to_string();
        if ALLOWED_AGENT_MODES.contains(&trimmed.as_str()) {
            overrides.agent_mode = trimmed;
            overrides.legacy_permission_mode = None;
        } else if LEGACY_PERMISSION_MODES.contains(&trimmed.as_str()) {
            overrides.legacy_permission_mode = Some(trimmed);
        } else {
            return Err(ApiError::bad_request(format!(
                "Invalid permissionMode. Allowed: {}",
                ALLOWED_AGENT_MODES.join(", ")
            )));
        }
    }

    save_bridge_overrides(state_dir, &overrides)?;
    Ok(read_remote_settings(
        state_dir,
        settings_path,
        workspaces,
        mcp_config_path,
        available_models,
    ))
}
