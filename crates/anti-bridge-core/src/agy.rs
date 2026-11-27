use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::models::{now_iso, DaemonStatus, ModelOption, ToolActivityEvent};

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

#[cfg(not(windows))]
fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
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
                let lines: Vec<&str> = text
                    .lines()
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty())
                    .collect();
                if let Some(exe) = lines
                    .iter()
                    .find(|l| l.to_ascii_lowercase().ends_with(".exe"))
                {
                    return (*exe).to_string();
                }
                if let Some(first) = lines.first() {
                    return (*first).to_string();
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        if !binary.contains('/') {
            if let Ok(path_env) = std::env::var("PATH") {
                for dir in std::env::split_paths(&path_env) {
                    let candidate = dir.join(binary);
                    if is_executable_file(&candidate) {
                        return candidate.to_string_lossy().into_owned();
                    }
                }
            }
            // GUI launches from Finder/desktop environments often omit ~/.local/bin & Homebrew from PATH.
            let mut fallbacks = Vec::new();
            if let Some(home) = dirs::home_dir() {
                fallbacks.push(home.join(".local").join("bin").join(binary));
                fallbacks.push(home.join(".gemini").join("bin").join(binary));
            }
            fallbacks.push(std::path::PathBuf::from("/opt/homebrew/bin").join(binary));
            fallbacks.push(std::path::PathBuf::from("/usr/local/bin").join(binary));
            for candidate in fallbacks {
                if is_executable_file(&candidate) {
                    return candidate.to_string_lossy().into_owned();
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
                version: Some(if ver.is_empty() {
                    "installed".to_string()
                } else {
                    ver
                }),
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

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for ch in chars.by_ref() {
                    if ch.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_models_output(raw: &str) -> Vec<ModelOption> {
    let mut seen = std::collections::HashSet::new();
    let mut models = Vec::new();
    for raw_line in raw.lines() {
        // Spinner lines redraw with `\r` before writing the first real model row.
        let after_cr = raw_line.rsplit('\r').next().unwrap_or(raw_line);
        let cleaned = strip_ansi(after_cr).trim().to_string();
        if cleaned.is_empty() {
            continue;
        }
        let mut parts = cleaned.splitn(2, char::is_whitespace);
        let Some(id) = parts.next().map(str::trim) else {
            continue;
        };
        let label = parts.next().map(str::trim).unwrap_or("");
        if id.is_empty()
            || id.starts_with('-')
            || id.ends_with(':')
            || id.eq_ignore_ascii_case("fetching")
            || id.eq_ignore_ascii_case("usage")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
        {
            continue;
        }
        if !seen.insert(id.to_string()) {
            continue;
        }
        models.push(ModelOption {
            id: id.to_string(),
            label: if label.is_empty() {
                id.to_string()
            } else {
                label.to_string()
            },
        });
    }
    models
}

pub async fn list_agy_models(binary: &str) -> Vec<ModelOption> {
    let args = vec!["models".to_string()];
    let mut cmd = build_agy_command(binary, &args);
    cmd.env("NO_COLOR", "1");
    match tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            parse_models_output(&String::from_utf8_lossy(&out.stdout))
        }
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone)]
pub struct PromptRunOptions {
    pub prompt: String,
    pub slash_command: Option<String>,
    pub workspace_path: String,
    pub conversation_id: Option<String>,
    pub model_override: Option<String>,
    pub agent_mode_override: Option<String>,
}

#[derive(Debug, Clone)]
pub enum AdapterEvent {
    ConversationBound(String),
    Delta(String),
    Tool(ToolActivityEvent),
    Completed(String),
    Failed(String),
}

#[derive(Debug, Clone)]
enum ParsedLine {
    Init(String),
    Delta(String),
    Tool {
        event: ToolActivityEvent,
        output_snippet: Option<String>,
    },
    Final {
        text: String,
        conversation_id: Option<String>,
    },
    Error(String),
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
    let compact: String = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let mut out: String = compact.chars().take(max_chars).collect();
    if compact.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn extract_tool_param_summary(params: Option<&serde_json::Value>) -> Option<String> {
    let obj = params?.as_object()?;
    for key in [
        "CommandLine",
        "command",
        "Path",
        "path",
        "TargetFile",
        "AbsolutePath",
        "DirectoryPath",
        "SearchPath",
        "Query",
        "query",
        "Url",
        "url",
    ] {
        if let Some(val) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(truncate_preview(trimmed, 160));
            }
        }
    }
    None
}

fn parse_agy_event_line(
    event_name: &str,
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Option<ParsedLine> {
    match event_name {
        "init" => {
            let cid = obj
                .get("conversation_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)?;
            Some(ParsedLine::Init(cid))
        }
        "step_update" => {
            let su = obj.get("step_update")?.as_object()?;
            let step_type = su.get("step_type").and_then(|v| v.as_str()).unwrap_or("");
            let state = su.get("state").and_then(|v| v.as_str()).unwrap_or("");
            let step_index = su.get("step_index").and_then(|v| v.as_u64()).unwrap_or(0);

            if step_type == "agent_response" {
                if let Some(delta) = su.get("text_delta").and_then(|v| v.as_str()) {
                    if !delta.is_empty() {
                        return Some(ParsedLine::Delta(delta.to_string()));
                    }
                }
                if let Some(text) = su.get("text").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        return Some(ParsedLine::Delta(text.to_string()));
                    }
                }
                return None;
            }

            if step_type == "tool" {
                let tool_info = su.get("tool_info").and_then(|v| v.as_object());
                let name = su
                    .get("tool_name")
                    .or_else(|| tool_info.and_then(|ti| ti.get("name")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let status = match state.to_ascii_uppercase().as_str() {
                    "DONE" | "COMPLETED" => "completed",
                    "ERROR" | "FAILED" | "CANCELLED" | "DENIED" => "failed",
                    _ => "running",
                }
                .to_string();

                let param_summary =
                    extract_tool_param_summary(tool_info.and_then(|ti| ti.get("parameters")));
                let output_raw = tool_info
                    .and_then(|ti| ti.get("output"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let output_snippet = output_raw.map(|s| truncate_preview(s, 220));

                let summary = match (&param_summary, &output_snippet) {
                    (Some(p), Some(out)) => format!("{p} -> {out}"),
                    (Some(p), None) => p.clone(),
                    (None, Some(out)) => out.clone(),
                    (None, None) => {
                        if status == "completed" {
                            "Tool finished".to_string()
                        } else if status == "failed" {
                            "Tool failed".to_string()
                        } else {
                            "Executing tool".to_string()
                        }
                    }
                };

                return Some(ParsedLine::Tool {
                    event: ToolActivityEvent {
                        id: format!("step-{step_index}"),
                        name,
                        status,
                        summary,
                        timestamp: now_iso(),
                    },
                    output_snippet,
                });
            }

            if step_type == "error" || state.eq_ignore_ascii_case("ERROR") {
                let msg = su
                    .get("error")
                    .and_then(|v| v.as_str())
                    .or_else(|| su.get("message").and_then(|v| v.as_str()))
                    .or_else(|| su.get("text_delta").and_then(|v| v.as_str()))
                    .unwrap_or("CLI step error")
                    .to_string();
                return Some(ParsedLine::Error(msg));
            }

            None
        }
        "result" => {
            let res = obj.get("result")?.as_object()?;
            let cid = res
                .get("conversation_id")
                .or_else(|| obj.get("conversation_id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let status = res.get("status").and_then(|v| v.as_str()).unwrap_or("");
            if status.eq_ignore_ascii_case("ERROR") || status.eq_ignore_ascii_case("FAILED") {
                let msg = res
                    .get("error")
                    .and_then(|v| v.as_str())
                    .or_else(|| res.get("message").and_then(|v| v.as_str()))
                    .or_else(|| res.get("response").and_then(|v| v.as_str()))
                    .unwrap_or("CLI returned error result")
                    .to_string();
                return Some(ParsedLine::Error(msg));
            }
            let text = res
                .get("response")
                .or_else(|| res.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(ParsedLine::Final {
                text,
                conversation_id: cid,
            })
        }
        "error" => {
            let msg = obj
                .get("error")
                .and_then(|e| {
                    e.get("message")
                        .and_then(|v| v.as_str())
                        .or_else(|| e.as_str())
                })
                .or_else(|| obj.get("message").and_then(|v| v.as_str()))
                .unwrap_or("CLI error")
                .to_string();
            Some(ParsedLine::Error(msg))
        }
        _ => None,
    }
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

    // 1. Primary schema: Antigravity CLI (`agy -p ... --output-format stream-json`)
    if let Some(event_name) = obj.get("event").and_then(|v| v.as_str()) {
        return parse_agy_event_line(event_name, obj);
    }

    // 2. Secondary fallback schema: `@google/gemini-cli` & generic `type`-keyed stream-json
    let msg_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let role = obj.get("role").and_then(|v| v.as_str()).unwrap_or("");

    if msg_type == "init" {
        if let Some(cid) = obj
            .get("session_id")
            .or_else(|| obj.get("conversation_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(ParsedLine::Init(cid.to_string()));
        }
        return None;
    }

    if role == "user" {
        return None;
    }

    if let Some(delta) = obj.get("delta").and_then(|v| v.as_str()) {
        if !delta.is_empty() {
            return Some(ParsedLine::Delta(delta.to_string()));
        }
    }
    if msg_type == "message" || msg_type == "assistant" {
        if let Some(content) = obj
            .get("content")
            .or_else(|| obj.get("text"))
            .and_then(|v| v.as_str())
        {
            if !content.is_empty() {
                return Some(ParsedLine::Delta(content.to_string()));
            }
        }
    }
    if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
        if (msg_type.is_empty() || msg_type.contains("delta")) && !text.is_empty() {
            return Some(ParsedLine::Delta(text.to_string()));
        }
    }
    if msg_type == "tool_use" || msg_type == "tool_call" || obj.contains_key("tool") {
        let id = obj
            .get("id")
            .or_else(|| obj.get("tool_id"))
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let name = obj
            .get("name")
            .or_else(|| obj.get("tool_name"))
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
            .map(String::from)
            .or_else(|| extract_tool_param_summary(obj.get("parameters").or_else(|| obj.get("input"))))
            .unwrap_or_else(|| "Executing tool".to_string());
        return Some(ParsedLine::Tool {
            event: ToolActivityEvent {
                id,
                name,
                status,
                summary,
                timestamp: now_iso(),
            },
            output_snippet: None,
        });
    }
    if msg_type == "tool_result" {
        let id = obj
            .get("tool_use_id")
            .or_else(|| obj.get("tool_id"))
            .or_else(|| obj.get("id"))
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let name = obj
            .get("name")
            .or_else(|| obj.get("tool_name"))
            .and_then(|v| v.as_str())
            .unwrap_or("tool")
            .to_string();
        let is_err = obj
            .get("is_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || obj
                .get("status")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case("error"))
                .unwrap_or(false);
        let output_snippet = obj
            .get("output")
            .and_then(|v| v.as_str())
            .map(|s| truncate_preview(s, 220))
            .filter(|s| !s.is_empty());
        let summary = obj
            .get("summary")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| output_snippet.clone())
            .unwrap_or_else(|| {
                if is_err {
                    "Tool returned error"
                } else {
                    "Tool finished"
                }
                .to_string()
            });
        return Some(ParsedLine::Tool {
            event: ToolActivityEvent {
                id,
                name,
                status: if is_err { "failed" } else { "completed" }.to_string(),
                summary,
                timestamp: now_iso(),
            },
            output_snippet,
        });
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
        let cid = obj
            .get("session_id")
            .or_else(|| obj.get("conversation_id"))
            .and_then(|v| v.as_str())
            .map(String::from);
        if let Some(res) = obj
            .get("result")
            .or_else(|| obj.get("response"))
            .and_then(|v| v.as_str())
        {
            return Some(ParsedLine::Final {
                text: res.to_string(),
                conversation_id: cid,
            });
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
                            _ => {
                                lower.contains("running")
                                    || lower.contains("active")
                                    || lower.contains("online")
                            }
                        };
                        let url = combined
                            .split_whitespace()
                            .find(|w| w.starts_with("http://") || w.starts_with("https://"))
                            .map(|w| w.trim_end_matches([',', '.', ')']).to_string());
                        DaemonStatus {
                            state: if out.status.success() {
                                if running {
                                    "running"
                                } else {
                                    "stopped"
                                }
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
        opts: PromptRunOptions,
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
                        opts.prompt,
                        "--output-format".to_string(),
                        "stream-json".to_string(),
                    ];
                    if let Some(cid) = opts
                        .conversation_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        args.push("--conversation".to_string());
                        args.push(cid.to_string());
                    }
                    if let Some(model) = opts
                        .model_override
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != "default")
                    {
                        args.push("--model".to_string());
                        args.push(model.to_string());
                    }
                    if let Some(mode) = opts
                        .agent_mode_override
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| matches!(*s, "plan" | "accept-edits" | "auto"))
                    {
                        args.push("--mode".to_string());
                        args.push(mode.to_string());
                    }
                    if allow_skip_permissions {
                        args.push("--dangerously-skip-permissions".to_string());
                    }

                    let mut cmd = build_agy_command(&binary, &args);
                    cmd.current_dir(&opts.workspace_path)
                        .env("NO_COLOR", "1")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped());

                    let mut child = match cmd.spawn() {
                        Ok(c) => c,
                        Err(e) => {
                            let _ =
                                tx.send(AdapterEvent::Failed(format!("Failed to spawn agy: {e}")));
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
                    let mut last_tool_output: Option<String> = None;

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
                                                Some(ParsedLine::Init(cid)) => {
                                                    let _ = tx.send(AdapterEvent::ConversationBound(cid));
                                                }
                                                Some(ParsedLine::Delta(d)) => {
                                                    accumulated.push_str(&d);
                                                    let _ = tx.send(AdapterEvent::Delta(d));
                                                }
                                                Some(ParsedLine::Tool { event, output_snippet }) => {
                                                    if let Some(out) = output_snippet {
                                                        last_tool_output = Some(out);
                                                    }
                                                    let _ = tx.send(AdapterEvent::Tool(event));
                                                }
                                                Some(ParsedLine::Final { text, conversation_id }) => {
                                                    if let Some(cid) = conversation_id {
                                                        let _ = tx.send(AdapterEvent::ConversationBound(cid));
                                                    }
                                                    if accumulated.trim().is_empty() && !text.trim().is_empty() {
                                                        accumulated.push_str(&text);
                                                        let _ = tx.send(AdapterEvent::Delta(text));
                                                    }
                                                }
                                                Some(ParsedLine::Error(e)) => {
                                                    err_accum.push_str(&e);
                                                    err_accum.push('\n');
                                                }
                                                None => {}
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
                        Ok(s) if s.success() && err_accum.trim().is_empty() => {
                            let final_text = if !accumulated.trim().is_empty() {
                                accumulated.trim().to_string()
                            } else if let Some(tool_out) = last_tool_output {
                                format!("Tool output:\n{tool_out}")
                            } else if !stderr_out.trim().is_empty() {
                                stderr_out.trim().to_string()
                            } else {
                                "(Completed with no text output)".to_string()
                            };
                            let _ = tx.send(AdapterEvent::Completed(final_text));
                        }
                        Ok(s) => {
                            let mut parts = Vec::new();
                            if !err_accum.trim().is_empty() {
                                parts.push(err_accum.trim().to_string());
                            }
                            if !stderr_out.trim().is_empty() {
                                parts.push(stderr_out.trim().to_string());
                            }
                            let msg = if !parts.is_empty() {
                                parts.join("\n")
                            } else {
                                format!("agy exited with status {s}")
                            };
                            let _ = tx.send(AdapterEvent::Failed(msg));
                        }
                        Err(e) => {
                            let _ = tx
                                .send(AdapterEvent::Failed(format!("Process wait error: {e}")));
                        }
                    }
                });
            }
            Self::Mock { .. } => {
                tokio::spawn(async move {
                    let trimmed = opts.prompt.trim().to_string();
                    let cmd = opts.slash_command.or_else(|| {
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

                    let chunks = mock_chunks(&trimmed, cmd.as_deref(), &opts.workspace_path);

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
                        summary: format!("Running on {}", opts.workspace_path),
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
            "Retained workspace path, recent decisions, and open tasks; pruned redundant tool logs."
                .to_string(),
        ],
        Some("/status") => vec![
            format!(
                "Remote Rust AntiBridge healthy (mock adapter on {}).\n",
                std::env::consts::OS
            ),
            format!("Active workspace: `{workspace_path}`\n"),
            "Streaming transport: WebSocket `/v1/stream` connected.".to_string(),
        ],
        _ => vec![
            format!("[AntiBridge Rust · mock] Received: \"{prompt}\"\n\n"),
            format!("Active workspace: `{workspace_path}`\n"),
            "Streaming over WebSocket is live. ".to_string(),
            "Install `agy` on this machine and select `auto` adapter to route turns directly to the Google Antigravity CLI."
                .to_string(),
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
        detail: "Simulated Antigravity remote-control daemon active (install `agy` for live CLI)"
            .to_string(),
        updated_at: now_iso(),
    }));
    let adapter = match requested_mode {
        "mock" => AgyAdapter::Mock {
            daemon: mock_daemon,
        },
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
                AgyAdapter::Mock {
                    daemon: mock_daemon,
                }
            }
        }
    };
    (adapter, probe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_agy_stream_json_events() {
        let init_line = r#"{"event":"init","conversation_id":"f41a186e-8fa9-4e6d-8a1e-c28819e1fb0e","init":{"cwd":"/srv/antigravity/anti-ios","permission_mode":"request-review"}}"#;
        match parse_stream_json_line(init_line) {
            Some(ParsedLine::Init(cid)) => assert_eq!(cid, "f41a186e-8fa9-4e6d-8a1e-c28819e1fb0e"),
            other => panic!("Expected Init, got {other:?}"),
        }

        let tool_start = r#"{"event":"step_update","step_update":{"conversation_id":"f41a186e-8fa9-4e6d-8a1e-c28819e1fb0e","step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls -la ."}}}}"#;
        match parse_stream_json_line(tool_start) {
            Some(ParsedLine::Tool { event, .. }) => {
                assert_eq!(event.id, "step-3");
                assert_eq!(event.name, "run_command");
                assert_eq!(event.status, "running");
                assert!(event.summary.contains("ls -la ."));
            }
            other => panic!("Expected running Tool, got {other:?}"),
        }

        let tool_done = r#"{"event":"step_update","step_update":{"conversation_id":"f41a186e-8fa9-4e6d-8a1e-c28819e1fb0e","step_index":3,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls -la ."},"output":"README.md\nPRODUCT.md\n"}}}"#;
        match parse_stream_json_line(tool_done) {
            Some(ParsedLine::Tool {
                event,
                output_snippet,
            }) => {
                assert_eq!(event.id, "step-3");
                assert_eq!(event.status, "completed");
                assert!(event.summary.contains("README.md"));
                assert!(output_snippet.unwrap_or_default().contains("PRODUCT.md"));
            }
            other => panic!("Expected completed Tool, got {other:?}"),
        }

        let delta_line = r#"{"event":"step_update","step_update":{"conversation_id":"f41a186e-8fa9-4e6d-8a1e-c28819e1fb0e","step_index":4,"state":"ACTIVE","step_type":"agent_response","text_delta":"PONG"}}"#;
        match parse_stream_json_line(delta_line) {
            Some(ParsedLine::Delta(d)) => assert_eq!(d, "PONG"),
            other => panic!("Expected Delta, got {other:?}"),
        }

        let result_line = r#"{"event":"result","result":{"conversation_id":"f41a186e-8fa9-4e6d-8a1e-c28819e1fb0e","status":"SUCCESS","response":"PONG\n","num_turns":1}}"#;
        match parse_stream_json_line(result_line) {
            Some(ParsedLine::Final {
                text,
                conversation_id,
            }) => {
                assert_eq!(text, "PONG\n");
                assert_eq!(
                    conversation_id.as_deref(),
                    Some("f41a186e-8fa9-4e6d-8a1e-c28819e1fb0e")
                );
            }
            other => panic!("Expected Final, got {other:?}"),
        }
    }

    #[test]
    fn parses_gemini_cli_fallback_and_ignores_user_echo() {
        let user_echo = r#"{"type":"message","role":"user","content":"hello"}"#;
        assert!(parse_stream_json_line(user_echo).is_none());

        let assistant_msg = r#"{"type":"message","role":"assistant","content":"hi there"}"#;
        match parse_stream_json_line(assistant_msg) {
            Some(ParsedLine::Delta(d)) => assert_eq!(d, "hi there"),
            other => panic!("Expected Delta, got {other:?}"),
        }
    }

    #[test]
    fn parses_agy_models_output_with_spinner() {
        let sample = "\r⠋ Fetching available models...\rgemini-4-neon-high             Gemini 4 Neon (High)\nclaude-opus-5-5-high           Claude Opus 5.5 (High)\n";
        let models = parse_models_output(sample);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gemini-4-neon-high");
        assert_eq!(models[0].label, "Gemini 4 Neon (High)");
        assert_eq!(models[1].id, "claude-opus-5-5-high");
    }
}
