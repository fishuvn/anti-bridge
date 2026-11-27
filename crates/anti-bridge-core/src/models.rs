use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub ok: bool,
    pub service: String,
    pub version: String,
    pub requires_auth: bool,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingClaimRequest {
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingClaimResponse {
    pub token: String,
    pub host_name: String,
    pub server_version: String,
    pub adapter: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCreateResponse {
    pub code: String,
    pub expires_at: String,
    pub pairing_uri: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonStatus {
    pub state: String,
    pub url: Option<String>,
    pub detail: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStatus {
    pub hostname: String,
    pub platform: String,
    pub uptime_seconds: u64,
    pub server_version: String,
    pub adapter: String,
    pub agy_installed: bool,
    pub agy_version: Option<String>,
    pub daemon: DaemonStatus,
    pub active_runs_count: usize,
    pub workspaces_count: usize,
    pub model_provider: String,
    pub permission_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolActivityEvent {
    pub id: String,
    pub name: String,
    pub status: String,
    pub summary: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub slash_command: Option<String>,
    pub status: String,
    pub tool_events: Vec<ToolActivityEvent>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub workspace_id: String,
    pub updated_at: String,
    pub message_count: usize,
    pub active_run_id: Option<String>,
    pub last_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDetail {
    pub id: String,
    pub title: String,
    pub workspace_id: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agy_conversation_id: Option<String>,
    pub messages: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionRequest {
    pub title: Option<String>,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageRequest {
    pub prompt: String,
    pub slash_command: Option<String>,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchMessageResponse {
    pub run_id: String,
    pub session_id: String,
    pub user_message: ChatMessage,
    pub assistant_message: ChatMessage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRun {
    pub id: String,
    pub session_id: String,
    pub workspace_id: String,
    pub assistant_message_id: String,
    pub prompt: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub tool_events: Vec<ToolActivityEvent>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommandItem {
    pub id: String,
    pub command: String,
    pub title: String,
    pub description: String,
    pub symbol: String,
    pub category: String,
    pub template: String,
    pub auto_send: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRoot {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInfo {
    pub id: String,
    pub name: String,
    pub path: String,
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub dirty_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_directory: bool,
    pub size: u64,
    pub modified_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryListing {
    pub path: String,
    pub entries: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePreview {
    pub path: String,
    pub size: u64,
    pub truncated: bool,
    pub is_binary: bool,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChangedFile {
    pub status: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitDetail {
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub changed_files: Vec<GitChangedFile>,
    pub diff: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MCPServerSummary {
    pub name: String,
    pub transport: String,
    pub target: String,
    pub enabled: bool,
}

fn default_setting_value() -> String {
    "default".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSettings {
    pub model_provider: String,
    pub permission_mode: String,
    #[serde(default = "default_setting_value")]
    pub selected_model: String,
    #[serde(default)]
    pub cli_default_model: Option<String>,
    #[serde(default)]
    pub available_models: Vec<ModelOption>,
    #[serde(default = "default_setting_value")]
    pub agent_mode: String,
    #[serde(default)]
    pub cli_agent_mode: Option<String>,
    #[serde(default)]
    pub read_only_cli_config: bool,
    pub trusted_workspaces: Vec<String>,
    pub mcp_servers: Vec<MCPServerSummary>,
    pub config_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSettingsPatch {
    pub model_provider: Option<String>,
    pub permission_mode: Option<String>,
    pub selected_model: Option<String>,
    pub agent_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStartInfo {
    pub host: String,
    pub advertise_host: String,
    pub port: u16,
    pub scheme: String,
    pub base_url: String,
    pub pairing_code: String,
    pub pairing_expires_at: String,
    pub pairing_uri: String,
    pub tls_fingerprint: Option<String>,
    pub adapter_mode: String,
    pub agy_installed: bool,
    pub agy_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeLogEntry {
    pub time: String,
    pub level: String,
    pub message: String,
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
