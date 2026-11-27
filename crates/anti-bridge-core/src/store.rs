use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::watch;
use uuid::Uuid;

use crate::config::set_private_permissions;
use crate::models::{
    now_iso, AgentRun, ChatMessage, SessionDetail, SessionSummary, SlashCommandItem,
    ToolActivityEvent,
};

pub fn builtin_slash_commands() -> Vec<SlashCommandItem> {
    vec![
        SlashCommandItem {
            id: "plan".into(),
            command: "/plan".into(),
            title: "Plan Task".into(),
            description: "Draft a step-by-step execution plan before making changes".into(),
            symbol: "list.bullet.clipboard".into(),
            category: "workflow".into(),
            template: "/plan ".into(),
            auto_send: false,
        },
        SlashCommandItem {
            id: "goal".into(),
            command: "/goal".into(),
            title: "Autonomous Goal".into(),
            description: "Run thorough multi-step execution until the goal is verified".into(),
            symbol: "target".into(),
            category: "workflow".into(),
            template: "/goal ".into(),
            auto_send: false,
        },
        SlashCommandItem {
            id: "agents".into(),
            command: "/agents".into(),
            title: "Agents Panel".into(),
            description: "Inspect active subagents and background workers".into(),
            symbol: "person.3.sequence".into(),
            category: "control".into(),
            template: "/agents".into(),
            auto_send: true,
        },
        SlashCommandItem {
            id: "compact".into(),
            command: "/compact".into(),
            title: "Compact Context".into(),
            description: "Summarize conversation history to free context window".into(),
            symbol: "arrow.down.right.and.arrow.up.left".into(),
            category: "session".into(),
            template: "/compact".into(),
            auto_send: true,
        },
        SlashCommandItem {
            id: "remote-control".into(),
            command: "/remote-control".into(),
            title: "Remote Link".into(),
            description: "Check or toggle Antigravity remote control session link".into(),
            symbol: "antenna.radiowaves.left.and.right".into(),
            category: "control".into(),
            template: "/remote-control".into(),
            auto_send: true,
        },
        SlashCommandItem {
            id: "config".into(),
            command: "/config".into(),
            title: "Config Status".into(),
            description: "Inspect current model provider and permission rules".into(),
            symbol: "slider.horizontal.3".into(),
            category: "control".into(),
            template: "/config".into(),
            auto_send: true,
        },
        SlashCommandItem {
            id: "status".into(),
            command: "/status".into(),
            title: "Host Status".into(),
            description: "Show active workspace, branch, and remote daemon health".into(),
            symbol: "waveform.path.ecg".into(),
            category: "control".into(),
            template: "/status".into(),
            auto_send: true,
        },
        SlashCommandItem {
            id: "diff".into(),
            command: "/diff".into(),
            title: "Summarize Diff".into(),
            description: "Review uncommitted changes in the active workspace".into(),
            symbol: "doc.text.magnifyingglass".into(),
            category: "workspace".into(),
            template: "Summarize uncommitted git diff and flag any risks.".into(),
            auto_send: true,
        },
        SlashCommandItem {
            id: "test".into(),
            command: "/test".into(),
            title: "Run Tests".into(),
            description: "Execute the project test suite and report failures".into(),
            symbol: "checkmark.shield".into(),
            category: "workspace".into(),
            template: "Run the test suite in the current workspace and summarize results.".into(),
            auto_send: true,
        },
    ]
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedSessions {
    updated_at: String,
    sessions: Vec<SessionDetail>,
}

pub struct BridgeStore {
    sessions_file: Option<PathBuf>,
    sessions: HashMap<String, SessionDetail>,
    runs: HashMap<String, AgentRun>,
    cancel_senders: HashMap<String, watch::Sender<bool>>,
}

impl BridgeStore {
    pub fn load(state_dir: Option<&Path>, default_workspace_id: &str) -> Self {
        let sessions_file = state_dir.map(|d| d.join("sessions.json"));
        let mut sessions = HashMap::new();
        if let Some(ref f) = sessions_file {
            if let Ok(raw) = std::fs::read_to_string(f) {
                if let Ok(parsed) = serde_json::from_str::<PersistedSessions>(&raw) {
                    for s in parsed.sessions {
                        sessions.insert(s.id.clone(), s);
                    }
                }
            }
        }
        let mut store = Self {
            sessions_file,
            sessions,
            runs: HashMap::new(),
            cancel_senders: HashMap::new(),
        };
        if store.sessions.is_empty() {
            store.create_session("Main Control Session", default_workspace_id);
            store.persist();
        }
        store
    }

    pub fn persist(&self) {
        let Some(ref file) = self.sessions_file else {
            return;
        };
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedSessions {
            updated_at: now_iso(),
            sessions: self.sessions.values().cloned().collect(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&payload) {
            let tmp = file.with_extension(format!("json.tmp.{}", std::process::id()));
            if std::fs::write(&tmp, format!("{json}\n")).is_ok() {
                set_private_permissions(&tmp);
                let _ = std::fs::rename(&tmp, file);
            }
        }
    }

    pub fn list_session_summaries(&self) -> Vec<SessionSummary> {
        let mut list: Vec<SessionSummary> = self
            .sessions
            .values()
            .map(|s| {
                let active_run_id = self
                    .runs
                    .values()
                    .find(|r| r.session_id == s.id && r.status == "running")
                    .map(|r| r.id.clone());
                let last_preview = s
                    .messages
                    .last()
                    .map(|m| m.content.chars().take(120).collect())
                    .unwrap_or_else(|| "No messages yet".to_string());
                SessionSummary {
                    id: s.id.clone(),
                    title: s.title.clone(),
                    workspace_id: s.workspace_id.clone(),
                    updated_at: s.updated_at.clone(),
                    message_count: s.messages.len(),
                    active_run_id,
                    last_preview,
                }
            })
            .collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        list
    }

    pub fn create_session(&mut self, title: &str, workspace_id: &str) -> SessionDetail {
        let now = now_iso();
        let trimmed = title.trim();
        let detail = SessionDetail {
            id: Uuid::new_v4().to_string(),
            title: if trimmed.is_empty() {
                "New Session".to_string()
            } else {
                trimmed.to_string()
            },
            workspace_id: workspace_id.to_string(),
            created_at: now.clone(),
            updated_at: now,
            agy_conversation_id: None,
            messages: Vec::new(),
        };
        self.sessions.insert(detail.id.clone(), detail.clone());
        detail
    }

    pub fn get_session(&self, id: &str) -> Option<SessionDetail> {
        self.sessions.get(id).cloned()
    }

    pub fn set_session_workspace(&mut self, session_id: &str, workspace_id: &str) {
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.workspace_id = workspace_id.to_string();
        }
    }

    pub fn set_session_conversation_id(&mut self, session_id: &str, conv_id: String) {
        if conv_id.trim().is_empty() {
            return;
        }
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.agy_conversation_id = Some(conv_id);
        }
    }

    pub fn delete_session(&mut self, id: &str) -> bool {
        let active_ids: Vec<String> = self
            .runs
            .values()
            .filter(|r| r.session_id == id && r.status == "running")
            .map(|r| r.id.clone())
            .collect();
        for run_id in active_ids {
            let _ = self.cancel_run(&run_id);
        }
        self.sessions.remove(id).is_some()
    }

    pub fn append_message(
        &mut self,
        session_id: &str,
        role: &str,
        content: &str,
        slash_command: Option<String>,
        status: &str,
    ) -> Option<ChatMessage> {
        let session = self.sessions.get_mut(session_id)?;
        let now = now_iso();
        let msg = ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: role.to_string(),
            content: content.to_string(),
            slash_command,
            status: status.to_string(),
            tool_events: Vec::new(),
            created_at: now.clone(),
        };
        session.messages.push(msg.clone());
        if session.messages.len() == 1 && role == "user" && session.title == "New Session" {
            let auto_title: String = content.chars().take(44).collect();
            let t = auto_title.trim();
            if !t.is_empty() {
                session.title = t.to_string();
            }
        }
        session.updated_at = now;
        Some(msg)
    }

    pub fn register_run(
        &mut self,
        session_id: &str,
        workspace_id: &str,
        prompt: &str,
        assistant_message_id: &str,
    ) -> (AgentRun, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        let run = AgentRun {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            workspace_id: workspace_id.to_string(),
            assistant_message_id: assistant_message_id.to_string(),
            prompt: prompt.to_string(),
            status: "running".to_string(),
            started_at: now_iso(),
            finished_at: None,
            tool_events: Vec::new(),
            error: None,
        };
        self.cancel_senders.insert(run.id.clone(), tx);
        self.runs.insert(run.id.clone(), run.clone());
        (run, rx)
    }

    pub fn append_delta(&mut self, session_id: &str, message_id: &str, delta: &str) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            if let Some(msg) = session.messages.iter_mut().find(|m| m.id == message_id) {
                msg.content.push_str(delta);
            }
        }
    }

    pub fn record_tool(&mut self, run_id: &str, session_id: &str, message_id: &str, event: ToolActivityEvent) {
        if let Some(run) = self.runs.get_mut(run_id) {
            if let Some(existing) = run.tool_events.iter_mut().find(|e| e.id == event.id) {
                *existing = event.clone();
            } else {
                run.tool_events.push(event.clone());
            }
        }
        if let Some(session) = self.sessions.get_mut(session_id) {
            if let Some(msg) = session.messages.iter_mut().find(|m| m.id == message_id) {
                if let Some(existing) = msg.tool_events.iter_mut().find(|e| e.id == event.id) {
                    *existing = event;
                } else {
                    msg.tool_events.push(event);
                }
            }
        }
    }

    pub fn finish_run(
        &mut self,
        run_id: &str,
        status: &str,
        content: Option<String>,
        error: Option<String>,
    ) -> Option<(AgentRun, Option<ChatMessage>)> {
        let run = self.runs.get_mut(run_id)?;
        if run.status != "running" {
            return None;
        }
        self.cancel_senders.remove(run_id);
        let finished_at = now_iso();
        run.status = status.to_string();
        run.finished_at = Some(finished_at.clone());
        run.error = error;
        let run_clone = run.clone();

        let mut updated_msg = None;
        if let Some(session) = self.sessions.get_mut(&run_clone.session_id) {
            if let Some(msg) = session
                .messages
                .iter_mut()
                .find(|m| m.id == run_clone.assistant_message_id)
            {
                if let Some(c) = content {
                    msg.content = c;
                }
                msg.status = status.to_string();
                updated_msg = Some(msg.clone());
            }
            session.updated_at = finished_at;
        }
        Some((run_clone, updated_msg))
    }

    pub fn cancel_run(&mut self, run_id: &str) -> Option<AgentRun> {
        let run = self.runs.get_mut(run_id)?;
        if run.status != "running" {
            return None;
        }
        if let Some(tx) = self.cancel_senders.remove(run_id) {
            let _ = tx.send(true);
        }
        let finished_at = now_iso();
        run.status = "cancelled".to_string();
        run.finished_at = Some(finished_at.clone());
        let run_clone = run.clone();

        if let Some(session) = self.sessions.get_mut(&run_clone.session_id) {
            if let Some(msg) = session
                .messages
                .iter_mut()
                .find(|m| m.id == run_clone.assistant_message_id)
            {
                msg.status = "cancelled".to_string();
                if msg.content.trim().is_empty() {
                    msg.content = "[Cancelled by Operator]".to_string();
                }
            }
            session.updated_at = finished_at;
        }
        Some(run_clone)
    }

    pub fn list_runs(&self) -> Vec<AgentRun> {
        let mut out: Vec<AgentRun> = self.runs.values().cloned().collect();
        out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        out.truncate(50);
        out
    }

    pub fn active_runs_count(&self) -> usize {
        self.runs.values().filter(|r| r.status == "running").count()
    }
}
