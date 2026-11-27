use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

use crate::agy::{
    create_adapter, list_agy_models, AdapterEvent, AgyAdapter, AgyProbe, PromptRunOptions,
};
use crate::config::{
    build_pairing_uri, detect_advertise_host, generate_pairing_code, load_or_create_token,
    normalize_workspaces, AppConfig, BRIDGE_VERSION,
};
use crate::models::{
    now_iso, BridgeLogEntry, BridgeStartInfo, CreateSessionRequest, DaemonStatus,
    DispatchMessageResponse, HealthResponse, HostStatus, ModelOption, PairingClaimRequest,
    PairingClaimResponse, PairingCreateResponse, RemoteSettingsPatch, SendMessageRequest,
    WorkspaceInfo, WorkspaceRoot,
};
use crate::security::{
    constant_time_token_equal, extract_bearer_token, ApiError, RateLimiter,
};
use crate::settings::{effective_cli_overrides, read_remote_settings, update_remote_settings};
use crate::store::{builtin_slash_commands, BridgeStore};
use crate::workspace::{
    inspect_git_detail, inspect_git_summary, list_workspace_files, read_workspace_file,
};

const PAIRING_TTL_SECS: u64 = 600;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let ApiError::Http(status, message) = self;
        (status, Json(json!({ "error": message }))).into_response()
    }
}

pub type LogCallback = Arc<dyn Fn(BridgeLogEntry) + Send + Sync>;
pub type ClientsCallback = Arc<dyn Fn(usize) + Send + Sync>;

pub struct BridgeOptions {
    pub config: AppConfig,
    pub state_dir: PathBuf,
    pub explicit_token: Option<String>,
    pub agy_binary: String,
    pub agy_settings_path: Option<PathBuf>,
    pub mcp_config_path: Option<PathBuf>,
    pub persist_sessions: bool,
    pub on_log: Option<LogCallback>,
    pub on_clients_change: Option<ClientsCallback>,
}

impl BridgeOptions {
    pub fn from_config(config: AppConfig, state_dir: PathBuf) -> Self {
        Self {
            config,
            state_dir,
            explicit_token: None,
            agy_binary: "agy".to_string(),
            agy_settings_path: None,
            mcp_config_path: None,
            persist_sessions: true,
            on_log: None,
            on_clients_change: None,
        }
    }
}

struct PairingRecord {
    expires_at: Instant,
}

struct AppState {
    token: String,
    host_name: String,
    advertise_host: String,
    scheme: String,
    bound_port: u16,
    tls_fingerprint: Option<String>,
    workspaces: Vec<WorkspaceRoot>,
    adapter: AgyAdapter,
    probe: AgyProbe,
    daemon_status: Mutex<DaemonStatus>,
    store: Mutex<BridgeStore>,
    pairing_codes: Mutex<HashMap<String, PairingRecord>>,
    pair_limiter: RateLimiter,
    ws_tx: broadcast::Sender<serde_json::Value>,
    ws_clients: AtomicUsize,
    started_at: Instant,
    state_dir: PathBuf,
    available_models: Vec<ModelOption>,
    agy_settings_path: Option<PathBuf>,
    mcp_config_path: Option<PathBuf>,
    on_log: Option<LogCallback>,
    on_clients_change: Option<ClientsCallback>,
}

impl AppState {
    fn log(&self, level: &str, message: impl Into<String>) {
        if let Some(ref cb) = self.on_log {
            cb(BridgeLogEntry {
                time: now_iso(),
                level: level.to_string(),
                message: message.into(),
            });
        }
    }

    fn require_auth(&self, headers: &HeaderMap, query_token: Option<&str>) -> Result<(), ApiError> {
        let candidate = extract_bearer_token(headers, query_token);
        if constant_time_token_equal(&self.token, candidate.as_deref()) {
            Ok(())
        } else {
            Err(ApiError::unauthorized(
                "Unauthorized. Provide Authorization: Bearer <token>.",
            ))
        }
    }

    fn issue_pairing(&self) -> PairingCreateResponse {
        let now = Instant::now();
        let code = generate_pairing_code();
        let expires_at_instant = now + Duration::from_secs(PAIRING_TTL_SECS);
        let expires_iso = (chrono::Utc::now() + chrono::Duration::seconds(PAIRING_TTL_SECS as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        {
            let mut map = self.pairing_codes.lock().expect("pairing mutex");
            map.retain(|_, v| v.expires_at > now);
            map.insert(
                code.clone(),
                PairingRecord {
                    expires_at: expires_at_instant,
                },
            );
        }
        let base_url = format!("{}://{}:{}", self.scheme, self.advertise_host, self.bound_port);
        let pairing_uri = build_pairing_uri(
            &base_url,
            &code,
            &self.host_name,
            self.tls_fingerprint.as_deref(),
        );
        self.log("info", format!("Issued one-time pairing code {code}"));
        PairingCreateResponse {
            code,
            expires_at: expires_iso,
            pairing_uri,
        }
    }

    fn resolve_workspace(&self, id: Option<&str>) -> Option<&WorkspaceRoot> {
        match id {
            Some(wanted) if !wanted.is_empty() => self.workspaces.iter().find(|w| w.id == wanted),
            _ => self.workspaces.first(),
        }
    }
}

enum ShutdownTrigger {
    Http(tokio::sync::oneshot::Sender<()>),
    Tls(axum_server::Handle<SocketAddr>),
}

pub struct BridgeHandle {
    state: Arc<AppState>,
    info: Mutex<BridgeStartInfo>,
    shutdown: Mutex<Option<ShutdownTrigger>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl BridgeHandle {
    pub fn info(&self) -> BridgeStartInfo {
        self.info.lock().expect("info mutex").clone()
    }

    pub fn token(&self) -> &str {
        &self.state.token
    }

    pub fn workspaces(&self) -> &[WorkspaceRoot] {
        &self.state.workspaces
    }

    pub fn client_count(&self) -> usize {
        self.state.ws_clients.load(Ordering::Relaxed)
    }

    pub fn issue_new_pairing(&self) -> PairingCreateResponse {
        let created = self.state.issue_pairing();
        let mut info = self.info.lock().expect("info mutex");
        info.pairing_code = created.code.clone();
        info.pairing_expires_at = created.expires_at.clone();
        info.pairing_uri = created.pairing_uri.clone();
        created
    }

    pub async fn stop(&self) {
        let trigger = self.shutdown.lock().expect("shutdown mutex").take();
        if let Some(t) = trigger {
            match t {
                ShutdownTrigger::Http(tx) => {
                    let _ = tx.send(());
                }
                ShutdownTrigger::Tls(handle) => {
                    handle.graceful_shutdown(Some(Duration::from_secs(3)));
                }
            }
        }
        let handle = self.task.lock().expect("task mutex").take();
        if let Some(h) = handle {
            let _ = h.await;
        }
        self.state.log("info", "Bridge stopped cleanly");
    }
}

pub async fn start_bridge_server(options: BridgeOptions) -> Result<BridgeHandle, String> {
    let token = load_or_create_token(&options.state_dir, options.explicit_token.as_deref())
        .map_err(|e| format!("Failed to load/create token: {e}"))?;
    let workspaces = normalize_workspaces(&options.config.workspaces);
    let default_ws_id = workspaces
        .first()
        .map(|w| w.id.as_str())
        .unwrap_or("default");

    let (adapter, probe) = create_adapter(
        &options.config.adapter,
        &options.agy_binary,
        options.config.allow_skip_permissions,
    )
    .await;
    let initial_daemon = adapter.daemon_command("status").await;
    let available_models = if matches!(adapter, AgyAdapter::Cli { .. }) && probe.installed {
        list_agy_models(&probe.binary).await
    } else {
        vec![
            ModelOption {
                id: "gemini-4-neon-high".to_string(),
                label: "Gemini 4 Neon (High)".to_string(),
            },
            ModelOption {
                id: "gemini-3.8-flash-high".to_string(),
                label: "Gemini 3.8 Flash (High)".to_string(),
            },
        ]
    };

    let store = BridgeStore::load(
        if options.persist_sessions {
            Some(options.state_dir.as_path())
        } else {
            None
        },
        default_ws_id,
    );

    let use_tls = !options.config.tls_cert_path.is_empty() && !options.config.tls_key_path.is_empty();
    let scheme = if use_tls { "https" } else { "http" }.to_string();
    let bind_addr_str = format!("{}:{}", options.config.host, options.config.port);

    let (bound_port, tls_config, http_listener, tls_std_listener) = if use_tls {
        let cfg = axum_server::tls_rustls::RustlsConfig::from_pem_file(
            &options.config.tls_cert_path,
            &options.config.tls_key_path,
        )
        .await
        .map_err(|e| format!("Invalid TLS cert/key: {e}"))?;
        let std_listener = std::net::TcpListener::bind(&bind_addr_str)
            .map_err(|e| format!("Cannot bind {bind_addr_str}: {e}"))?;
        let port = std_listener
            .local_addr()
            .map_err(|e| format!("Cannot inspect bound address: {e}"))?
            .port();
        (port, Some(cfg), None, Some(std_listener))
    } else {
        let listener = tokio::net::TcpListener::bind(&bind_addr_str)
            .await
            .map_err(|e| format!("Cannot bind {bind_addr_str}: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Cannot inspect bound address: {e}"))?
            .port();
        (port, None, Some(listener), None)
    };

    let advertise_host = detect_advertise_host(&options.config.host);
    let (ws_tx, _) = broadcast::channel(256);

    let state = Arc::new(AppState {
        token,
        host_name: options.config.host_name.clone(),
        advertise_host: advertise_host.clone(),
        scheme: scheme.clone(),
        bound_port,
        tls_fingerprint: None,
        workspaces,
        adapter,
        probe,
        daemon_status: Mutex::new(initial_daemon),
        store: Mutex::new(store),
        pairing_codes: Mutex::new(HashMap::new()),
        pair_limiter: RateLimiter::new(10, Duration::from_secs(60)),
        ws_tx,
        ws_clients: AtomicUsize::new(0),
        started_at: Instant::now(),
        state_dir: options.state_dir,
        available_models,
        agy_settings_path: options.agy_settings_path,
        mcp_config_path: options.mcp_config_path,
        on_log: options.on_log,
        on_clients_change: options.on_clients_change,
    });

    let initial_pairing = state.issue_pairing();
    let base_url = format!("{scheme}://{advertise_host}:{bound_port}");
    let start_info = BridgeStartInfo {
        host: options.config.host.clone(),
        advertise_host,
        port: bound_port,
        scheme,
        base_url: base_url.clone(),
        pairing_code: initial_pairing.code,
        pairing_expires_at: initial_pairing.expires_at,
        pairing_uri: initial_pairing.pairing_uri,
        tls_fingerprint: None,
        adapter_mode: state.adapter.mode().to_string(),
        agy_installed: state.probe.installed,
        agy_version: state.probe.version.clone(),
    };

    let router = build_router(state.clone());

    let (shutdown_trigger, task) = if let (Some(cfg), Some(std_listener)) = (tls_config, tls_std_listener) {
        let handle = axum_server::Handle::<SocketAddr>::new();
        let handle_clone = handle.clone();
        let tls_server = axum_server::from_tcp_rustls(std_listener, cfg)
            .map_err(|e| format!("Failed to initialize TLS server: {e}"))?;
        let join = tokio::spawn(async move {
            let _ = tls_server
                .handle(handle_clone)
                .serve(router.into_make_service_with_connect_info::<SocketAddr>())
                .await;
        });
        (ShutdownTrigger::Tls(handle), join)
    } else {
        let listener = http_listener.expect("HTTP listener present");
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let join = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
        });
        (ShutdownTrigger::Http(tx), join)
    };

    state.log(
        "info",
        format!(
            "Listening on {base_url} (adapter: {})",
            state.adapter.mode()
        ),
    );

    Ok(BridgeHandle {
        state,
        info: Mutex::new(start_info),
        shutdown: Mutex::new(Some(shutdown_trigger)),
        task: Mutex::new(Some(task)),
    })
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/v1/health", get(handle_health))
        .route("/v1/pair/claim", post(handle_pair_claim))
        .route("/v1/pair/create", post(handle_pair_create))
        .route("/v1/status", get(handle_status))
        .route("/v1/daemon/{action}", post(handle_daemon))
        .route("/v1/commands", get(handle_commands))
        .route("/v1/sessions", get(handle_list_sessions).post(handle_create_session))
        .route("/v1/sessions/{id}", get(handle_get_session).delete(handle_delete_session))
        .route("/v1/sessions/{id}/messages", post(handle_send_message))
        .route("/v1/runs", get(handle_list_runs))
        .route("/v1/runs/{run_id}/cancel", post(handle_cancel_run))
        .route("/v1/workspaces", get(handle_list_workspaces))
        .route("/v1/workspaces/{id}/files", get(handle_workspace_files))
        .route("/v1/workspaces/{id}/file", get(handle_workspace_file))
        .route("/v1/workspaces/{id}/git", get(handle_workspace_git))
        .route("/v1/settings", get(handle_get_settings).patch(handle_patch_settings))
        .route("/v1/stream", get(handle_ws_upgrade))
        .with_state(state)
}

async fn handle_health() -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        service: "antiremote-bridge".to_string(),
        version: BRIDGE_VERSION.to_string(),
        requires_auth: true,
        timestamp: now_iso(),
    })
}

async fn handle_pair_claim(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<PairingClaimRequest>,
) -> Result<Json<PairingClaimResponse>, ApiError> {
    if !state.pair_limiter.check(&addr.ip().to_string()) {
        return Err(ApiError::too_many_requests(
            "Too many pairing attempts. Retry shortly.",
        ));
    }
    let submitted = body.code.trim().to_uppercase();
    let now = Instant::now();
    let valid = {
        let mut map = state.pairing_codes.lock().expect("pairing mutex");
        match map.remove(&submitted) {
            Some(rec) if rec.expires_at > now => true,
            _ => false,
        }
    };
    if !valid {
        return Err(ApiError::unauthorized("Invalid or expired pairing code."));
    }
    state.log("info", format!("Device paired from {}", addr.ip()));
    Ok(Json(PairingClaimResponse {
        token: state.token.clone(),
        host_name: state.host_name.clone(),
        server_version: BRIDGE_VERSION.to_string(),
        adapter: state.adapter.mode().to_string(),
    }))
}

async fn handle_pair_create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<PairingCreateResponse>, ApiError> {
    state.require_auth(&headers, None)?;
    Ok(Json(state.issue_pairing()))
}

async fn handle_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<HostStatus>, ApiError> {
    state.require_auth(&headers, None)?;
    let settings = read_remote_settings(
        &state.state_dir,
        state.agy_settings_path.as_deref(),
        &state.workspaces,
        state.mcp_config_path.as_deref(),
        &state.available_models,
    );
    let daemon = state.daemon_status.lock().expect("daemon mutex").clone();
    let active_runs_count = state.store.lock().expect("store mutex").active_runs_count();
    Ok(Json(HostStatus {
        hostname: state.host_name.clone(),
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        uptime_seconds: state.started_at.elapsed().as_secs(),
        server_version: BRIDGE_VERSION.to_string(),
        adapter: state.adapter.mode().to_string(),
        agy_installed: state.probe.installed,
        agy_version: state.probe.version.clone(),
        daemon,
        active_runs_count,
        workspaces_count: state.workspaces.len(),
        model_provider: settings.model_provider,
        permission_mode: settings.permission_mode,
    }))
}

async fn handle_daemon(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(action): AxumPath<String>,
) -> Result<Json<DaemonStatus>, ApiError> {
    state.require_auth(&headers, None)?;
    if !matches!(action.as_str(), "start" | "stop" | "status") {
        return Err(ApiError::bad_request("Invalid daemon action"));
    }
    let updated = state.adapter.daemon_command(&action).await;
    *state.daemon_status.lock().expect("daemon mutex") = updated.clone();
    let _ = state.ws_tx.send(json!({
        "type": "daemon.updated",
        "daemon": updated
    }));
    Ok(Json(updated))
}

async fn handle_commands(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.require_auth(&headers, None)?;
    Ok(Json(json!({ "commands": builtin_slash_commands() })))
}

async fn handle_list_sessions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.require_auth(&headers, None)?;
    let sessions = state.store.lock().expect("store mutex").list_session_summaries();
    Ok(Json(json!({ "sessions": sessions })))
}

async fn handle_create_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CreateSessionRequest>,
) -> Result<(StatusCode, Json<crate::models::SessionDetail>), ApiError> {
    state.require_auth(&headers, None)?;
    let ws = state
        .resolve_workspace(body.workspace_id.as_deref())
        .ok_or_else(|| ApiError::bad_request("Unknown workspaceId"))?;
    let title = body.title.as_deref().unwrap_or("New Session");
    let created = {
        let mut store = state.store.lock().expect("store mutex");
        let s = store.create_session(title, &ws.id);
        store.persist();
        s
    };
    Ok((StatusCode::CREATED, Json(created)))
}

async fn handle_get_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<crate::models::SessionDetail>, ApiError> {
    state.require_auth(&headers, None)?;
    let session = state
        .store
        .lock()
        .expect("store mutex")
        .get_session(&id)
        .ok_or_else(|| ApiError::not_found("Session not found"))?;
    Ok(Json(session))
}

async fn handle_delete_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.require_auth(&headers, None)?;
    let deleted = {
        let mut store = state.store.lock().expect("store mutex");
        let ok = store.delete_session(&id);
        if ok {
            store.persist();
        }
        ok
    };
    if !deleted {
        return Err(ApiError::not_found("Session not found"));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn handle_send_message(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<SendMessageRequest>,
) -> Result<(StatusCode, Json<DispatchMessageResponse>), ApiError> {
    state.require_auth(&headers, None)?;
    let prompt = body.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err(ApiError::bad_request("Prompt cannot be empty"));
    }
    if prompt.len() > 32_000 {
        return Err(ApiError::bad_request("Prompt exceeds 32,000 character limit"));
    }
    let slash_command = body
        .slash_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let (ws_id, ws_path, existing_conv_id, user_msg, assistant_msg, run, cancel_rx) = {
        let mut store = state.store.lock().expect("store mutex");
        let session = store
            .get_session(&session_id)
            .ok_or_else(|| ApiError::not_found("Session not found"))?;
        let existing_conv_id = session.agy_conversation_id.clone();
        let target_ws_id = body.workspace_id.as_deref().unwrap_or(&session.workspace_id);
        let ws = state
            .resolve_workspace(Some(target_ws_id))
            .or_else(|| state.resolve_workspace(None))
            .ok_or_else(|| ApiError::bad_request("No valid workspace configured on host"))?;
        let ws_id = ws.id.clone();
        let ws_path = ws.path.clone();

        store.set_session_workspace(&session_id, &ws_id);
        let user_msg = store
            .append_message(&session_id, "user", &prompt, slash_command.clone(), "completed")
            .ok_or_else(|| ApiError::not_found("Session not found"))?;
        let assistant_msg = store
            .append_message(&session_id, "assistant", "", slash_command.clone(), "streaming")
            .ok_or_else(|| ApiError::not_found("Session not found"))?;
        let (run, cancel_rx) = store.register_run(&session_id, &ws_id, &prompt, &assistant_msg.id);
        store.persist();
        (ws_id, ws_path, existing_conv_id, user_msg, assistant_msg, run, cancel_rx)
    };

    let _ = state.ws_tx.send(json!({
        "type": "run.started",
        "runId": run.id,
        "sessionId": session_id,
        "messageId": assistant_msg.id,
        "prompt": prompt
    }));

    let (model_override, agent_mode_override) = effective_cli_overrides(&state.state_dir);
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AdapterEvent>();
    state.adapter.spawn_prompt(
        PromptRunOptions {
            prompt,
            slash_command,
            workspace_path: ws_path,
            conversation_id: existing_conv_id,
            model_override,
            agent_mode_override,
        },
        cancel_rx,
        ev_tx,
    );

    let state_clone = state.clone();
    let run_id = run.id.clone();
    let sess_id = session_id.clone();
    let msg_id = assistant_msg.id.clone();
    let _ = ws_id;

    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            match ev {
                AdapterEvent::ConversationBound(conv_id) => {
                    let mut store = state_clone.store.lock().expect("store mutex");
                    store.set_session_conversation_id(&sess_id, conv_id);
                    store.persist();
                }
                AdapterEvent::Delta(delta) => {
                    state_clone
                        .store
                        .lock()
                        .expect("store mutex")
                        .append_delta(&sess_id, &msg_id, &delta);
                    let _ = state_clone.ws_tx.send(json!({
                        "type": "message.delta",
                        "runId": run_id,
                        "sessionId": sess_id,
                        "messageId": msg_id,
                        "delta": delta
                    }));
                }
                AdapterEvent::Tool(tool_ev) => {
                    state_clone
                        .store
                        .lock()
                        .expect("store mutex")
                        .record_tool(&run_id, &sess_id, &msg_id, tool_ev.clone());
                    let _ = state_clone.ws_tx.send(json!({
                        "type": "tool.event",
                        "runId": run_id,
                        "sessionId": sess_id,
                        "messageId": msg_id,
                        "event": tool_ev
                    }));
                }
                AdapterEvent::Completed(final_text) => {
                    let finished = {
                        let mut store = state_clone.store.lock().expect("store mutex");
                        let res = store.finish_run(&run_id, "completed", Some(final_text), None);
                        if res.is_some() {
                            store.persist();
                        }
                        res
                    };
                    if let Some((_, msg)) = finished {
                        let _ = state_clone.ws_tx.send(json!({
                            "type": "run.completed",
                            "runId": run_id,
                            "sessionId": sess_id,
                            "messageId": msg_id,
                            "message": msg
                        }));
                    }
                    break;
                }
                AdapterEvent::Failed(err_msg) => {
                    let finished = {
                        let mut store = state_clone.store.lock().expect("store mutex");
                        let res = store.finish_run(&run_id, "failed", None, Some(err_msg.clone()));
                        if res.is_some() {
                            store.persist();
                        }
                        res
                    };
                    if finished.is_some() {
                        let _ = state_clone.ws_tx.send(json!({
                            "type": "run.failed",
                            "runId": run_id,
                            "sessionId": sess_id,
                            "messageId": msg_id,
                            "error": err_msg
                        }));
                    }
                    break;
                }
            }
        }
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(DispatchMessageResponse {
            run_id: run.id,
            session_id,
            user_message: user_msg,
            assistant_message: assistant_msg,
        }),
    ))
}

async fn handle_list_runs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.require_auth(&headers, None)?;
    let runs = state.store.lock().expect("store mutex").list_runs();
    Ok(Json(json!({ "runs": runs })))
}

async fn handle_cancel_run(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.require_auth(&headers, None)?;
    let cancelled = {
        let mut store = state.store.lock().expect("store mutex");
        let res = store.cancel_run(&run_id);
        if res.is_some() {
            store.persist();
        }
        res
    }
    .ok_or_else(|| ApiError::not_found("Active run not found"))?;

    let _ = state.ws_tx.send(json!({
        "type": "run.cancelled",
        "runId": cancelled.id,
        "sessionId": cancelled.session_id,
        "messageId": cancelled.assistant_message_id
    }));

    Ok(Json(json!({ "cancelled": true, "run": cancelled })))
}

async fn handle_list_workspaces(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.require_auth(&headers, None)?;
    let mut enriched = Vec::with_capacity(state.workspaces.len());
    for ws in &state.workspaces {
        let (is_git_repo, branch, dirty_count) = inspect_git_summary(&ws.path).await;
        enriched.push(WorkspaceInfo {
            id: ws.id.clone(),
            name: ws.name.clone(),
            path: ws.path.clone(),
            is_git_repo,
            branch,
            dirty_count,
        });
    }
    Ok(Json(json!({ "workspaces": enriched })))
}

#[derive(Deserialize)]
struct PathQuery {
    path: Option<String>,
}

async fn handle_workspace_files(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<PathQuery>,
) -> Result<Json<crate::models::DirectoryListing>, ApiError> {
    state.require_auth(&headers, None)?;
    let ws = state
        .resolve_workspace(Some(&id))
        .ok_or_else(|| ApiError::not_found("Workspace not found"))?;
    let listing = list_workspace_files(&ws.path, query.path.as_deref().unwrap_or(""))?;
    Ok(Json(listing))
}

async fn handle_workspace_file(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<PathQuery>,
) -> Result<Json<crate::models::FilePreview>, ApiError> {
    state.require_auth(&headers, None)?;
    let ws = state
        .resolve_workspace(Some(&id))
        .ok_or_else(|| ApiError::not_found("Workspace not found"))?;
    let file_data = read_workspace_file(&ws.path, query.path.as_deref().unwrap_or(""))?;
    Ok(Json(file_data))
}

async fn handle_workspace_git(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<crate::models::GitDetail>, ApiError> {
    state.require_auth(&headers, None)?;
    let ws = state
        .resolve_workspace(Some(&id))
        .ok_or_else(|| ApiError::not_found("Workspace not found"))?;
    let detail = inspect_git_detail(&ws.path).await;
    Ok(Json(detail))
}

async fn handle_get_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<crate::models::RemoteSettings>, ApiError> {
    state.require_auth(&headers, None)?;
    Ok(Json(read_remote_settings(
        &state.state_dir,
        state.agy_settings_path.as_deref(),
        &state.workspaces,
        state.mcp_config_path.as_deref(),
        &state.available_models,
    )))
}

async fn handle_patch_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(patch): Json<RemoteSettingsPatch>,
) -> Result<Json<crate::models::RemoteSettings>, ApiError> {
    state.require_auth(&headers, None)?;
    let updated = update_remote_settings(
        &state.state_dir,
        state.agy_settings_path.as_deref(),
        patch,
        &state.workspaces,
        state.mcp_config_path.as_deref(),
        &state.available_models,
    )?;
    Ok(Json(updated))
}

#[derive(Deserialize)]
struct StreamQuery {
    token: Option<String>,
}

async fn handle_ws_upgrade(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    state.require_auth(&headers, query.token.as_deref())?;
    Ok(ws.on_upgrade(move |socket| handle_ws_connection(socket, state)))
}

async fn handle_ws_connection(socket: WebSocket, state: Arc<AppState>) {
    let count = state.ws_clients.fetch_add(1, Ordering::Relaxed) + 1;
    if let Some(ref cb) = state.on_clients_change {
        cb(count);
    }
    state.log("info", format!("Connected iOS stream clients: {count}"));

    let (mut sender, mut receiver) = socket.split();
    let mut rx = state.ws_tx.subscribe();

    let daemon = state.daemon_status.lock().expect("daemon mutex").clone();
    let active_runs: Vec<_> = state
        .store
        .lock()
        .expect("store mutex")
        .list_runs()
        .into_iter()
        .filter(|r| r.status == "running")
        .collect();

    let hello = json!({
        "type": "connected",
        "serverTime": now_iso(),
        "activeRuns": active_runs,
        "daemon": daemon
    });
    let _ = sender.send(Message::Text(hello.to_string().into())).await;

    let mut ping_interval = tokio::time::interval(Duration::from_secs(25));
    ping_interval.tick().await;

    loop {
        tokio::select! {
            _ = ping_interval.tick() => {
                if sender.send(Message::Ping(b"ping".to_vec().into())).await.is_err() {
                    break;
                }
            }
            ev = rx.recv() => {
                match ev {
                    Ok(payload) => {
                        if sender.send(Message::Text(payload.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                            if v.get("type").and_then(|t| t.as_str()) == Some("ping") {
                                let pong = json!({ "type": "pong", "serverTime": now_iso() });
                                if sender.send(Message::Text(pong.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    let remaining = state.ws_clients.fetch_sub(1, Ordering::Relaxed).saturating_sub(1);
    if let Some(ref cb) = state.on_clients_change {
        cb(remaining);
    }
    state.log("info", format!("Connected iOS stream clients: {remaining}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{default_app_data_dir_for, load_app_config, save_app_config};
    use crate::qr::{render_svg_qr, render_terminal_qr};
    use std::path::Path;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use uuid::Uuid;

    fn make_temp_dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("antibridge-rs-{name}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[tokio::test]
    async fn e2e_auth_pairing_streaming_jail_settings_and_qr() {
        let tmp = make_temp_dir("e2e");
        let ws_dir = tmp.join("workspace");
        std::fs::create_dir_all(ws_dir.join("src")).unwrap();
        std::fs::write(ws_dir.join("README.md"), "# Sample\nHello Rust AntiBridge\n").unwrap();
        std::fs::write(ws_dir.join("src").join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(
            ws_dir.join("mcp_config.json"),
            r#"{"mcpServers":{"demoMcp":{"serverUrl":"https://mcp.internal/sse","env":{"SECRET":"never-leak"}}}}"#,
        )
        .unwrap();

        let outside = tmp.join("outside-secret.txt");
        std::fs::write(&outside, "TOP_SECRET").unwrap();
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&outside, ws_dir.join("escape-link.txt"));

        let cfg = AppConfig {
            host: "127.0.0.1".into(),
            port: 0,
            host_name: "rust-rig".into(),
            adapter: "mock".into(),
            workspaces: vec![ws_dir.to_string_lossy().into_owned()],
            ..AppConfig::default()
        };
        let agy_cfg_path = tmp.join("agy-settings.json");
        let original_agy_cfg = "{\n  \"agentMode\": \"plan\",\n  \"model\": \"gemini-4-neon-high\",\n  \"colorScheme\": \"tokyo night\"\n}\n";
        std::fs::write(&agy_cfg_path, original_agy_cfg).unwrap();

        let mut opts = BridgeOptions::from_config(cfg, tmp.join("state"));
        opts.agy_settings_path = Some(agy_cfg_path.clone());
        opts.mcp_config_path = Some(ws_dir.join("mcp_config.json"));

        let handle = start_bridge_server(opts).await.expect("bridge start");
        let info = handle.info();
        let base = format!("http://127.0.0.1:{}", info.port);
        let client = reqwest::Client::new();

        // 1. Health open, protected blocked without auth
        let h: HealthResponse = client.get(format!("{base}/v1/health")).send().await.unwrap().json().await.unwrap();
        assert!(h.ok && h.requires_auth);
        let unauth = client.get(format!("{base}/v1/status")).send().await.unwrap();
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 2. Claim pairing code once and burn replay
        let claim: PairingClaimResponse = client
            .post(format!("{base}/v1/pair/claim"))
            .json(&json!({ "code": info.pairing_code }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(claim.host_name, "rust-rig");
        assert!(claim.token.len() >= 32);

        let replay = client
            .post(format!("{base}/v1/pair/claim"))
            .json(&json!({ "code": info.pairing_code }))
            .send()
            .await
            .unwrap();
        assert_eq!(replay.status(), reqwest::StatusCode::UNAUTHORIZED);

        let auth = format!("Bearer {}", claim.token);

        // 3. Status + daemon start/stop + commands
        let status: HostStatus = client
            .get(format!("{base}/v1/status"))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status.daemon.state, "running");

        let stopped: DaemonStatus = client
            .post(format!("{base}/v1/daemon/stop"))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(stopped.state, "stopped");

        // 4. WebSocket streaming + chat dispatch
        let mut ws_req = format!("ws://127.0.0.1:{}/v1/stream", info.port)
            .into_client_request()
            .unwrap();
        ws_req.headers_mut().insert("Authorization", auth.parse().unwrap());
        let (mut ws_stream, _) = tokio_tungstenite::connect_async(ws_req).await.unwrap();

        let first_msg = ws_stream.next().await.unwrap().unwrap();
        assert!(first_msg.to_text().unwrap().contains("\"connected\""));

        let created: crate::models::SessionDetail = client
            .post(format!("{base}/v1/sessions"))
            .header("Authorization", &auth)
            .json(&json!({ "title": "Rust E2E" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        let dispatched: DispatchMessageResponse = client
            .post(format!("{base}/v1/sessions/{}/messages", created.id))
            .header("Authorization", &auth)
            .json(&json!({ "prompt": "/plan Ship Rust bridge", "slashCommand": "/plan" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        let mut saw_delta = false;
        let mut saw_tool = false;
        let mut saw_done = false;
        while let Some(Ok(frame)) = tokio::time::timeout(Duration::from_secs(4), ws_stream.next())
            .await
            .unwrap()
        {
            if let Ok(txt) = frame.to_text() {
                if let Ok(ev) = serde_json::from_str::<serde_json::Value>(txt) {
                    if ev.get("runId").and_then(|v| v.as_str()) == Some(dispatched.run_id.as_str()) {
                        match ev.get("type").and_then(|v| v.as_str()) {
                            Some("message.delta") => saw_delta = true,
                            Some("tool.event") => saw_tool = true,
                            Some("run.completed") => {
                                saw_done = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        assert!(saw_delta && saw_tool && saw_done);

        // 5. Workspace jail: valid read + traversal + Windows drive/UNC + symlink escape blocked
        let ws_list: serde_json::Value = client
            .get(format!("{base}/v1/workspaces"))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let ws_id = ws_list["workspaces"][0]["id"].as_str().unwrap().to_string();

        let readme: crate::models::FilePreview = client
            .get(format!("{base}/v1/workspaces/{ws_id}/file?path=README.md"))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(readme.content.contains("Hello Rust AntiBridge"));

        let trav = client
            .get(format!("{base}/v1/workspaces/{ws_id}/file?path=../outside-secret.txt"))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_eq!(trav.status(), reqwest::StatusCode::FORBIDDEN);

        let drive = client
            .get(format!("{base}/v1/workspaces/{ws_id}/file?path={}", urlencoding::encode("C:\\Windows\\win.ini")))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_eq!(drive.status(), reqwest::StatusCode::BAD_REQUEST);

        let unc = client
            .get(format!("{base}/v1/workspaces/{ws_id}/file?path={}", urlencoding::encode("\\\\srv\\share\\x")))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_eq!(unc.status(), reqwest::StatusCode::BAD_REQUEST);

        #[cfg(unix)]
        {
            let sym = client
                .get(format!("{base}/v1/workspaces/{ws_id}/file?path=escape-link.txt"))
                .header("Authorization", &auth)
                .send()
                .await
                .unwrap();
            assert_eq!(sym.status(), reqwest::StatusCode::FORBIDDEN);
        }

        // 6. Settings patch validation, read-only CLI config guarantee & MCP secret redaction
        let settings_text = client
            .get(format!("{base}/v1/settings"))
            .header("Authorization", &auth)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(settings_text.contains("demoMcp"));
        assert!(!settings_text.contains("never-leak"));

        let patched: crate::models::RemoteSettings = client
            .patch(format!("{base}/v1/settings"))
            .header("Authorization", &auth)
            .json(&json!({ "selectedModel": "claude-opus-5-5-high", "agentMode": "accept-edits" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(patched.selected_model, "claude-opus-5-5-high");
        assert_eq!(patched.agent_mode, "accept-edits");
        assert_eq!(patched.cli_default_model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(patched.cli_agent_mode.as_deref(), Some("plan"));
        assert!(patched.read_only_cli_config);

        let (eff_model, eff_mode) = effective_cli_overrides(&tmp.join("state"));
        assert_eq!(eff_model.as_deref(), Some("claude-opus-5-5-high"));
        assert_eq!(eff_mode.as_deref(), Some("accept-edits"));

        // Verify legacy PATCH payload still succeeds without mutating ~/.gemini/antigravity-cli/settings.json
        let legacy_patched: crate::models::RemoteSettings = client
            .patch(format!("{base}/v1/settings"))
            .header("Authorization", &auth)
            .json(&json!({ "modelProvider": "vertex", "permissionMode": "strict" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(legacy_patched.model_provider, "vertex");
        assert_eq!(legacy_patched.permission_mode, "strict");

        // Crucially, the host CLI settings.json MUST remain byte-for-byte identical!
        assert_eq!(
            std::fs::read_to_string(&agy_cfg_path).unwrap(),
            original_agy_cfg
        );

        let bad_patch = client
            .patch(format!("{base}/v1/settings"))
            .header("Authorization", &auth)
            .json(&json!({ "agentMode": "invalid" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_patch.status(), reqwest::StatusCode::BAD_REQUEST);

        // 7. QR terminal + SVG & OS config path tests
        assert!(render_terminal_qr(&info.pairing_uri).contains('█'));
        let svg = render_svg_qr(&info.pairing_uri);
        assert!(svg.contains("<svg") && svg.contains("</svg>"));

        let win_dir = default_app_data_dir_for("windows", None, Some("C:\\Users\\Op\\AppData\\Roaming"), None, Path::new("C:\\Users\\Op"));
        assert!(win_dir.to_string_lossy().ends_with("AntiBridge"));
        let mac_dir = default_app_data_dir_for("macos", None, None, None, Path::new("/Users/op"));
        assert!(mac_dir.to_string_lossy().replace('\\', "/").ends_with("Application Support/AntiBridge"));

        let (cfg_path, saved_cfg) = save_app_config(&tmp.join("cfg"), AppConfig { port: 9191, start_minimized: true, ..AppConfig::default() }).unwrap();
        let (loaded_path, loaded_cfg) = load_app_config(&tmp.join("cfg"));
        assert_eq!(cfg_path, loaded_path);
        assert_eq!(loaded_cfg.port, saved_cfg.port);
        assert!(loaded_cfg.start_minimized);

        handle.stop().await;
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
