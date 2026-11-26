use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::models::{now_iso, DaemonStatus, ToolActivityEvent};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn configure_cmd(cmd: &mut Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

async fn resolve_agy_binary(binary: &str) -> String {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("where.exe");
        cmd.arg(binary);
        configure_cmd(&mut cmd);
        if let Ok(out) = cmd.output().await {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<&str> = text.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
                if let Some(exe) = lines.iter().find(|l| l.to_ascii_lowercase().ends_with(".exe")) {
                    return (*exe).to_string();
                }
                if let Some(first) = lines.first() {
                    return (*first).to_string();
                }
            }
        }
    }
    binary.to_string()
}

fn build_agy_command(binary: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        let lower = binary.to_ascii_lowercase();
        if lower.ends_with(".cmd") || lower.ends_with(".bat") {
            let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string());
            let mut cmd = Command::new(comspec);
            cmd.args(["/d", "/s", "/c", binary]);
            cmd.args(args);
            configure_cmd(&mut cmd);
            return cmd;
        }
    }
    let mut cmd = Command::new(binary);
    cmd.args(args);
    configure_cmd(&mut cmd);
    cmd
}

#[derive(Debug, Clone)]
pub struct AgyProbe {
    pub installed: bool,
    pub version: Option<String>,
    pub binary: String,
}

pub async fn probe_agy_binary(binary: &str) -> AgyProbe {
    let resolved = resolve_agy_binary(binary).await;
    let args = vec!["--version".to_string()];
    let mut cmd = build_agy_command(&resolved, &args);
    match tokio::time::timeout(std::time::Duration::from_secs(4), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
            AgyProbe {
                installed: true,
                version: Some(if ver.is_empty() { "installed".to_string() } else { ver }),
                binary: resolved,
            }
        }
        _ => AgyProbe {
            installed: false,
            version: None,
            binary: resolved,
        },
    }
}

#[derive(Debug, Clone)]
pub enum AdapterEvent {
    Delta(String),
    Tool(ToolActivityEvent),
    Completed(String),
    Failed(String),
}

enum ParsedLine {
    Delta(String),
    Tool(ToolActivityEvent),
    Final(String),
    Error(String),
}

fn parse_stream_json_line(line: &str) -> Option<ParsedLine> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return Some(ParsedLine::Delta(format!("{trimmed}\n")));
    };
    let obj = val.as_object()?;
    if let Some(delta) = obj.get("delta").and_then(|v| v.as_str()) {
        return Some(ParsedLine::Delta(delta.to_string()));
    }
    let msg_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
        if msg_type.is_empty() || msg_type.contains("delta") || msg_type == "message" {
            return Some(ParsedLine::Delta(text.to_string()));
        }
    }
    if msg_type == "assistant" {
        if let Some(content) = obj.get("content").and_then(|v| v.as_str()) {
            return Some(ParsedLine::Delta(content.to_string()));
        }
    }
    if msg_type == "tool_use" || msg_type == "tool_call" || obj.contains_key("tool") {
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let name = obj
            .get("name")
            .or_else(|| obj.get("tool"))
            .and_then(|v| v.as_str())
            .unwrap_or("tool")
            .to_string();
        let status = obj
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("running")
            .to_string();
        let summary = obj
            .get("summary")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("input").and_then(|i| i.get("command")).and_then(|v| v.as_str()))
            .or_else(|| obj.get("input").and_then(|i| i.get("path")).and_then(|v| v.as_str()))
            .unwrap_or("Executing tool")
            .to_string();
        return Some(ParsedLine::Tool(ToolActivityEvent {
            id,
            name,
            status,
            summary,
            timestamp: now_iso(),
        }));
    }
    if msg_type == "tool_result" {
        let id = obj
            .get("tool_use_id")
            .or_else(|| obj.get("id"))
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("tool")
            .to_string();
        let is_err = obj.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false);
        let summary = obj
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or(if is_err { "Tool returned error" } else { "Tool finished" })
            .to_string();
        return Some(ParsedLine::Tool(ToolActivityEvent {
            id,
            name,
            status: if is_err { "failed" } else { "completed" }.to_string(),
            summary,
            timestamp: now_iso(),
        }));
    }
    if msg_type == "error" {
        if let Some(err) = obj.get("error") {
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .or_else(|| err.as_str())
                .unwrap_or("CLI error")
                .to_string();
            return Some(ParsedLine::Error(msg));
        }
    }
    if msg_type == "result" {
        if let Some(res) = obj.get("result").and_then(|v| v.as_str()) {
            return Some(ParsedLine::Final(res.to_string()));
        }
    }
    None
}

#[derive(Clone)]
pub enum AgyAdapter {
    Cli {
        binary: String,
        allow_skip_permissions: bool,
    },
    Mock {
        daemon: Arc<Mutex<DaemonStatus>>,
    },
}

impl AgyAdapter {
    pub fn mode(&self) -> &'static str {
        match self {
            Self::Cli { .. } => "agy",
            Self::Mock { .. } => "mock",
        }
    }

    pub async fn daemon_command(&self, action: &str) -> DaemonStatus {
        match self {
            Self::Cli { binary, .. } => {
                let args = vec!["remote-control".to_string(), action.to_string()];
                let mut cmd = build_agy_command(binary, &args);
                match tokio::time::timeout(std::time::Duration::from_secs(15), cmd.output()).await {
                    Ok(Ok(out)) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        let combined = format!("{stdout}\n{stderr}").trim().to_string();
                        let lower = combined.to_ascii_lowercase();
                        let running = match action {
                            "start" => out.status.success(),
                            "stop" => false,
                            _ => lower.contains("running") || lower.contains("active") || lower.contains("online"),
                        };
                        let url = combined
                            .split_whitespace()
                            .find(|w| w.starts_with("http://") || w.starts_with("https://"))
                            .map(|w| w.trim_end_matches([',', '.', ')']).to_string());
                        DaemonStatus {
                            state: if out.status.success() {
                                if running { "running" } else { "stopped" }
                            } else {
                                "error"
                            }
                            .to_string(),
                            url,
                            detail: if combined.is_empty() {
                                format!("agy remote-control {action} completed")
                            } else {
                                combined
                            },
                            updated_at: now_iso(),
                        }
                    }
                    Ok(Err(e)) => DaemonStatus {
                        state: "error".to_string(),
                        url: None,
                        detail: format!("Failed to spawn agy: {e}"),
                        updated_at: now_iso(),
                    },
                    Err(_) => DaemonStatus {
                        state: "error".to_string(),
                        url: None,
                        detail: format!("Timed out running agy remote-control {action}"),
                        updated_at: now_iso(),
                    },
                }
            }
            Self::Mock { daemon } => {
                let mut guard = daemon.lock().expect("mock daemon mutex");
                match action {
                    "start" => {
                        *guard = DaemonStatus {
                            state: "running".to_string(),
                            url: Some("https://antigravity.local/remote-control/sim".to_string()),
                            detail: "Simulated remote-control daemon started".to_string(),
                            updated_at: now_iso(),
                        };
                    }
                    "stop" => {
                        *guard = DaemonStatus {
                            state: "stopped".to_string(),
                            url: None,
                            detail: "Simulated remote-control daemon stopped".to_string(),
                            updated_at: now_iso(),
                        };
                    }
                    _ => {}
                }
                guard.clone()
            }
        }
    }

    pub fn spawn_prompt(
        &self,
        prompt: String,
        slash_command: Option<String>,
        workspace_path: String,
        mut cancel_rx: watch::Receiver<bool>,
        tx: mpsc::UnboundedSender<AdapterEvent>,
    ) {
        match self.clone() {
            Self::Cli {
                binary,
                allow_skip_permissions,
            } => {
                tokio::spawn(async move {
                    let mut args = vec![
                        "-p".to_string(),
                        prompt,
                        "--output-format".to_string(),
                        "stream-json".to_string(),
                    ];
                    if allow_skip_permissions {
                        args.push("--dangerously-skip-permissions".to_string());
                    }
                    let mut cmd = build_agy_command(&binary, &args);
                    cmd.current_dir(&workspace_path)
                        .env("NO_COLOR", "1")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped());

                    let mut child = match cmd.spawn() {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = tx.send(AdapterEvent::Failed(format!("Failed to spawn agy: {e}")));
                            return;
                        }
                    };

                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();
                    let stderr_task = tokio::spawn(async move {
                        let mut buf = String::new();
                        if let Some(se) = stderr {
                            let mut lines = BufReader::new(se).lines();
                            while let Ok(Some(l)) = lines.next_line().await {
                                buf.push_str(&l);
                                buf.push('\n');
                            }
                        }
                        buf
                    });

                    let mut accumulated = String::new();
                    let mut err_accum = String::new();

                    if let Some(so) = stdout {
                        let mut lines = BufReader::new(so).lines();
                        loop {
                            tokio::select! {
                                _ = cancel_rx.changed() => {
                                    if *cancel_rx.borrow() {
                                        let _ = child.kill().await;
                                        return;
                                    }
                                }
                                next = lines.next_line() => {
                                    match next {
                                        Ok(Some(line)) => {
                                            match parse_stream_json_line(&line) {
                                                Some(ParsedLine::Delta(d)) => {
                                                    accumulated.push_str(&d);
                                                    let _ = tx.send(AdapterEvent::Delta(d));
                                                }
                                                Some(ParsedLine::Tool(ev)) => {
                                                    let _ = tx.send(AdapterEvent::Tool(ev));
                                                }
                                                Some(ParsedLine::Final(f)) if accumulated.is_empty() => {
                                                    accumulated.push_str(&f);
                                                    let _ = tx.send(AdapterEvent::Delta(f));
                                                }
                                                Some(ParsedLine::Error(e)) => {
                                                    err_accum.push_str(&e);
                                                    err_accum.push('\n');
                                                }
                                                _ => {}
                                            }
                                        }
                                        Ok(None) => break,
                                        Err(_) => break,
                                    }
                                }
                            }
                        }
                    }

                    if *cancel_rx.borrow() {
                        let _ = child.kill().await;
                        return;
                    }

                    let status = child.wait().await;
                    let stderr_out = stderr_task.await.unwrap_or_default();
                    match status {
                        Ok(s) if s.success() => {
                            let final_text = if accumulated.trim().is_empty() {
                                "(Completed with no text output)".to_string()
                            } else {
                                accumulated.trim().to_string()
                            };
                            let _ = tx.send(AdapterEvent::Completed(final_text));
                        }
                        Ok(s) => {
                            let msg = if !stderr_out.trim().is_empty() {
                                stderr_out.trim().to_string()
                            } else if !err_accum.trim().is_empty() {
                                err_accum.trim().to_string()
                            } else {
                                format!("agy exited with status {s}")
                            };
                            let _ = tx.send(AdapterEvent::Failed(msg));
                        }
                        Err(e) => {
                            let _ = tx.send(AdapterEvent::Failed(format!("Process wait error: {e}")));
                        }
                    }
                });
            }
            Self::Mock { .. } => {
                tokio::spawn(async move {
                    let trimmed = prompt.trim().to_string();
                    let cmd = slash_command.or_else(|| {
                        if trimmed.starts_with('/') {
                            trimmed.split_whitespace().next().map(String::from)
                        } else {
                            None
                        }
                    });
                    let tool_id = Uuid::new_v4().to_string();
                    let tool_name = cmd
                        .as_deref()
                        .map(|c| format!("slash:{c}"))
                        .unwrap_or_else(|| "workspace.inspect".to_string());

                    let chunks = mock_chunks(&trimmed, cmd.as_deref(), &workspace_path);

                    tokio::select! {
                        _ = cancel_rx.changed() => { if *cancel_rx.borrow() { return; } }
                        _ = tokio::time::sleep(std::time::Duration::from_millis(35)) => {}
                    }
                    if *cancel_rx.borrow() {
                        return;
                    }

                    let _ = tx.send(AdapterEvent::Tool(ToolActivityEvent {
                        id: tool_id.clone(),
                        name: tool_name.clone(),
                        status: "running".to_string(),
                        summary: format!("Running on {workspace_path}"),
                        timestamp: now_iso(),
                    }));

                    let mut accumulated = String::new();
                    for chunk in chunks {
                        tokio::select! {
                            _ = cancel_rx.changed() => { if *cancel_rx.borrow() { return; } }
                            _ = tokio::time::sleep(std::time::Duration::from_millis(40)) => {}
                        }
                        if *cancel_rx.borrow() {
                            return;
                        }
                        accumulated.push_str(&chunk);
                        let _ = tx.send(AdapterEvent::Delta(chunk));
                    }

                    if *cancel_rx.borrow() {
                        return;
                    }

                    let _ = tx.send(AdapterEvent::Tool(ToolActivityEvent {
                        id: tool_id,
                        name: tool_name,
                        status: "completed".to_string(),
                        summary: "Finished execution cleanly".to_string(),
                        timestamp: now_iso(),
                    }));
                    let _ = tx.send(AdapterEvent::Completed(accumulated));
                });
            }
        }
    }
}

fn mock_chunks(prompt: &str, cmd: Option<&str>, workspace_path: &str) -> Vec<String> {
    match cmd {
        Some("/agents") => vec![
            "Active agent pool on remote host:\n\n".to_string(),
            "1. **coordinator** — idle, ready for task dispatch\n".to_string(),
            "2. **code-reviewer** — standby (read-only)\n".to_string(),
            "3. **test-engineer** — standby\n\n".to_string(),
            format!("Workspace: `{workspace_path}`"),
        ],
        Some("/plan") => vec![
            "Execution plan drafted:\n\n".to_string(),
            "1. Inspect target files and git status in active workspace.\n".to_string(),
            "2. Apply minimal scoped edits and keep API contracts intact.\n".to_string(),
            "3. Run automated verification suite and report diff summary.\n\n".to_string(),
            format!("Prompt received: \"{prompt}\""),
        ],
        Some("/compact") => vec![
            "Context compacted for current session.\n".to_string(),
            "Retained workspace path, recent decisions, and open tasks; pruned redundant tool logs.".to_string(),
        ],
        Some("/status") => vec![
            format!("Remote Rust AntiBridge healthy (mock adapter on {}).\n", std::env::consts::OS),
            format!("Active workspace: `{workspace_path}`\n"),
            "Streaming transport: WebSocket `/v1/stream` connected.".to_string(),
        ],
        _ => vec![
            format!("[AntiBridge Rust · mock] Received: \"{prompt}\"\n\n"),
            format!("Active workspace: `{workspace_path}`\n"),
            "Streaming over WebSocket is live. ".to_string(),
            "Install `agy` on this machine and select `auto` adapter to route turns directly to the Google Antigravity CLI.".to_string(),
        ],
    }
}

pub async fn create_adapter(
    requested_mode: &str,
    binary: &str,
    allow_skip_permissions: bool,
) -> (AgyAdapter, AgyProbe) {
    let probe = probe_agy_binary(binary).await;
    let mock_daemon = Arc::new(Mutex::new(DaemonStatus {
        state: "running".to_string(),
        url: Some("https://antigravity.local/remote-control/sim".to_string()),
        detail: "Simulated Antigravity remote-control daemon active (install `agy` for live CLI)".to_string(),
        updated_at: now_iso(),
    }));
    let adapter = match requested_mode {
        "mock" => AgyAdapter::Mock { daemon: mock_daemon },
        "agy" => AgyAdapter::Cli {
            binary: probe.binary.clone(),
            allow_skip_permissions,
        },
        _ => {
            if probe.installed {
                AgyAdapter::Cli {
                    binary: probe.binary.clone(),
                    allow_skip_permissions,
                }
            } else {
                AgyAdapter::Mock { daemon: mock_daemon }
            }
        }
    };
    (adapter, probe)
}
