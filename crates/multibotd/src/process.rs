use crate::providers::antigravity::{
    AgyStreamAccumulator, AgyStreamOutput, append_history_record, hosted_history_path,
    is_conversation_id, native_brain_transcript,
};
use crate::providers::claude::sanitize_claude_project_dir;
use crate::providers::{
    ArchiveStore, ArchivedEntry, DiscoveryContext, LiveActivity, MetadataStore, SessionMetaEntry,
    now_ms, sha256_hex, strip_base64_cow, summarize_session_by_agent, system_time_ms,
};
use anyhow::{Context, Result, anyhow};
use multibot_proto::{
    AgentKind, EffortLevel, PermissionLevel, ServerEvent, SessionOptions, SessionSummary,
    ToolStatus,
};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

pub const MAX_QUEUED_PROMPTS_PER_SESSION: usize = 20;
pub const MAX_SESSION_TITLE_CHARS: usize = 63;

mod antigravity;
mod args;
mod dispatch;
mod sessions;
mod shell;
mod stream;

use args::*;
#[cfg(test)]
use shell::{switch_shell_client_at, validate_client_tty};
pub use stream::apply_agy_stream_output;
use stream::{append_agy_user_row, read_harness_output};

struct ActiveProcess {
    options: SessionOptions,
    pid: u32,
    cwd: Option<String>,
    source_path: PathBuf,
    stdin_tx: Option<mpsc::UnboundedSender<String>>,
    busy: bool,
    interrupted: bool,
}

#[derive(Debug, Clone)]
struct QueuedPrompt {
    message_id: String,
    agent: AgentKind,
    cwd: Option<String>,
    text: String,
    options: Option<SessionOptions>,
}

#[derive(Default)]
struct ProcessState {
    active: HashMap<String, ActiveProcess>,
    queues: HashMap<String, VecDeque<QueuedPrompt>>,
}

pub struct ProcessManager {
    home: PathBuf,
    out_tx: mpsc::UnboundedSender<ServerEvent>,
    state: Arc<Mutex<ProcessState>>,
    seq: AtomicU64,
    #[cfg(test)]
    test_bin_override: Mutex<Option<PathBuf>>,
}

impl ProcessManager {
    pub fn new(home: PathBuf, out_tx: mpsc::UnboundedSender<ServerEvent>) -> Arc<Self> {
        Arc::new(Self {
            home,
            out_tx,
            state: Arc::new(Mutex::new(ProcessState::default())),
            seq: AtomicU64::new(1),
            #[cfg(test)]
            test_bin_override: Mutex::new(None),
        })
    }

    #[cfg(test)]
    fn set_test_bin_override(&self, path: Option<PathBuf>) {
        *self
            .test_bin_override
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = path;
    }

    fn resolve_agent_binary(&self, bin_name: &str) -> PathBuf {
        #[cfg(test)]
        if let Some(ref p) = *self
            .test_bin_override
            .lock()
            .unwrap_or_else(|e| e.into_inner())
        {
            return p.clone();
        }
        resolve_binary(&self.home, bin_name)
    }

    pub fn shutdown_idle_hosts(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active.retain(|_, process| {
            if !process.busy && process.stdin_tx.is_some() {
                process.stdin_tx.take();
                if process.pid != 0 {
                    let _ = std::process::Command::new("kill")
                        .args(["-s", "TERM", &process.pid.to_string()])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                false
            } else {
                true
            }
        });
    }

    fn multibot_bin(&self) -> PathBuf {
        std::env::current_exe().unwrap_or_else(|_| self.home.join(".multibot/multibotd"))
    }

    pub fn active_session_ids(&self) -> HashSet<String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active
            .iter()
            .filter(|(_, p)| p.busy)
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn active_session_pids(&self) -> HashMap<String, u32> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active
            .iter()
            .map(|(id, process)| (id.clone(), process.pid))
            .collect()
    }

    /// Sessions this daemon holds open, busy or idle-connected.
    ///
    /// A chat nobody is prompting is still a chat the person has open. The desktop lists these,
    /// so leaving them out would hide live work while the transcript history stays on disk.
    pub fn connected_session_ids(&self) -> HashSet<String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active
            .keys()
            .chain(
                guard
                    .queues
                    .iter()
                    .filter(|(_, q)| !q.is_empty())
                    .map(|(id, _)| id),
            )
            .cloned()
            .collect()
    }

    pub fn is_session_busy(&self, session_id: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.active.get(session_id).is_some_and(|p| p.busy)
    }

    /// Whether `session_id` has a live `agy` process whose stdin is still open.
    ///
    /// `busy` is about the turn, not about whether the process can take another message. A
    /// hosted `agy` keeps reading stdin after its turn ends and while background tools run.
    fn session_accepts_live_stdin(&self, session_id: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active
            .get(session_id)
            .is_some_and(|p| !p.interrupted && p.stdin_tx.is_some())
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed)
    }

    pub async fn send_prompt(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        options: Option<SessionOptions>,
    ) -> Result<(String, Option<String>)> {
        if text.trim().is_empty() {
            return Err(anyhow!("prompt text is empty"));
        }
        // Cross-session messages carry no options; keep a live host's model and permissions.
        let options = options.or_else(|| {
            (agent == AgentKind::Antigravity)
                .then(|| {
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .active
                        .get(session_id)
                        .map(|p| p.options.clone())
                })
                .flatten()
        });
        if agent == AgentKind::Antigravity {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.active.get(session_id).is_some_and(|p| p.interrupted) {
                state.active.remove(session_id);
            }
        }
        if agent != AgentKind::Antigravity || !self.session_accepts_live_stdin(session_id) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(interrupted) = state
                .active
                .get(session_id)
                .filter(|p| p.interrupted || p.busy)
                .map(|p| p.interrupted)
            {
                let queue = state.queues.entry(session_id.to_string()).or_default();
                if queue.len() >= MAX_QUEUED_PROMPTS_PER_SESSION {
                    return Err(anyhow!(
                        "session prompt queue full (max {MAX_QUEUED_PROMPTS_PER_SESSION})"
                    ));
                }
                let prompt = QueuedPrompt {
                    message_id: format!("q-{}-{}", now_ms(), self.next_seq()),
                    agent,
                    cwd: cwd.map(String::from),
                    text: text.to_string(),
                    options,
                };
                let queue_id = prompt.message_id.clone();
                if interrupted {
                    queue.push_front(prompt);
                } else {
                    queue.push_back(prompt);
                }
                return Ok(("queued behind active turn".into(), Some(queue_id)));
            }
        }
        let result =
            self.dispatch_prompt_internal(session_id, agent, cwd, text, false, options.as_ref());
        if result.is_ok() {
            self.notify_session_working(session_id, true);
        }
        result.map(|detail| (detail, None))
    }

    // An agent can finish without touching its transcript, so filesystem watches alone
    // cannot advance the desktop's pending queue.
    fn notify_session_working(&self, session_id: &str, working: bool) {
        let _ = self.out_tx.send(ServerEvent::HistoryAppend {
            session_id: session_id.into(),
            messages: Vec::new(),
            latest_offset: None,
            working: Some(working),
            todos: Vec::new(),
            probe_sha256: None,
        });
    }

    fn dispatch_prompt_internal(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        is_new_session: bool,
        options: Option<&SessionOptions>,
    ) -> Result<String> {
        let mut handover = crate::continuity::load(&self.home, session_id)?;
        let codex_needs_thread = agent == AgentKind::Codex
            && self
                .resolve_session_source_path(session_id, agent, cwd)
                .starts_with(self.home.join(".multibot"))
            && MetadataStore::load(&self.home)
                .get(session_id)
                .is_none_or(|m| m.native_session_id.is_none());
        let first_turn = handover
            .as_ref()
            .is_some_and(|h| !h.started || codex_needs_thread);
        let enriched = if let Some(h) = handover.as_ref().filter(|_| first_turn) {
            crate::continuity::prompt(&h.context, text)?
        } else {
            text.to_string()
        };
        let fallback = SessionOptions {
            model: handover.as_ref().and_then(|h| h.target.model.clone()),
            ..Default::default()
        };
        let result = self.dispatch_prompt_native(
            session_id,
            agent,
            cwd,
            &enriched,
            is_new_session || first_turn,
            options.or(Some(&fallback)),
        )?;
        if first_turn {
            if let Some(h) = handover.as_mut() {
                h.started = true;
                crate::continuity::save(&self.home, session_id, h)?;
            }
        }
        Ok(result)
    }

    fn register_one_shot_child(
        self: &Arc<Self>,
        session_id: String,
        cwd: Option<String>,
        source_path: PathBuf,
        mut child: Child,
    ) {
        let pid = child.id().unwrap_or(0);
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.active.insert(
                session_id.clone(),
                ActiveProcess {
                    options: SessionOptions::default(),
                    pid,
                    cwd,
                    source_path,
                    stdin_tx: None,
                    busy: true,
                    interrupted: false,
                },
            );
        }
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            let stderr = child.stderr.take();
            let (status, stderr) = tokio::join!(child.wait(), async {
                match stderr {
                    Some(stderr) => stream::read_codex_stderr(stderr).await,
                    None => None,
                }
            });
            mgr.report_child_failure(&session_id, pid, status, stderr);
            mgr.on_process_exit(&session_id, pid);
        });
    }

    fn report_child_failure(
        &self,
        session_id: &str,
        pid: u32,
        status: std::io::Result<std::process::ExitStatus>,
        stderr: Option<String>,
    ) {
        if status.as_ref().is_ok_and(|s| s.success()) {
            return;
        }
        let failed_active = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .get(session_id)
            .is_some_and(|p| p.pid == pid && !p.interrupted);
        if failed_active {
            let status = match status {
                Ok(status) => status.to_string(),
                Err(err) => err.to_string(),
            };
            let _ = self.out_tx.send(ServerEvent::PromptStatus {
                session_id: session_id.into(),
                message_id: String::new(),
                status: "failed".into(),
                detail: format!(
                    "Agent exited with {status}{}",
                    stderr.map(|s| format!(": {s}")).unwrap_or_default()
                ),
            });
        }
    }

    fn on_process_exit(self: &Arc<Self>, session_id: &str, exited_pid: u32) {
        let removed_matching = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .active
                .get(session_id)
                .is_some_and(|p| p.pid == exited_pid)
            {
                guard.active.remove(session_id);
                true
            } else {
                false
            }
        };
        if removed_matching {
            self.notify_session_working(session_id, false);
            self.drain_next_queued(session_id);
        }
    }

    fn drain_next_queued(self: &Arc<Self>, session_id: &str) {
        loop {
            let next = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if guard
                    .active
                    .get(session_id)
                    .is_some_and(|p| p.busy || p.interrupted)
                {
                    return;
                }
                let popped = guard.queues.get_mut(session_id).and_then(|q| q.pop_front());
                if guard.queues.get(session_id).is_some_and(|q| q.is_empty()) {
                    guard.queues.remove(session_id);
                }
                popped
            };

            let Some(qp) = next else {
                return;
            };

            match self.dispatch_prompt_internal(
                session_id,
                qp.agent,
                qp.cwd.as_deref(),
                &qp.text,
                false,
                qp.options.as_ref(),
            ) {
                Ok(detail) => {
                    self.notify_session_working(session_id, true);
                    let _ = self.out_tx.send(ServerEvent::PromptStatus {
                        session_id: session_id.to_string(),
                        message_id: qp.message_id,
                        status: "sent".to_string(),
                        detail,
                    });
                    return;
                }
                Err(err) => {
                    let _ = self.out_tx.send(ServerEvent::PromptStatus {
                        session_id: session_id.to_string(),
                        message_id: qp.message_id,
                        status: "failed".to_string(),
                        detail: err.to_string(),
                    });
                    // Continue draining remaining queued prompts instead of stranding the queue.
                }
            }
        }
    }

    fn emit_prompt_event(&self, event: ServerEvent) -> ServerEvent {
        let _ = self.out_tx.send(event.clone());
        event
    }

    pub async fn interrupt_session(&self, session_id: String, _agent: AgentKind) -> ServerEvent {
        let pid_opt = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.active.get_mut(&session_id).map(|p| {
                p.interrupted = true;
                p.stdin_tx = None;
                p.pid
            })
        };
        let Some(pid) = pid_opt else {
            return self.emit_prompt_event(ServerEvent::SessionInterrupted {
                session_id,
                ok: false,
                detail: "no active hosted process for session".to_string(),
            });
        };
        if pid == 0 {
            return self.emit_prompt_event(ServerEvent::SessionInterrupted {
                session_id,
                ok: false,
                detail: "process already exited".to_string(),
            });
        }

        let status = Command::new("kill")
            .args(["-s", "INT", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;

        match status {
            Ok(s) if s.success() => self.emit_prompt_event(ServerEvent::SessionInterrupted {
                session_id,
                ok: true,
                detail: format!("sent SIGINT to pid {pid}"),
            }),
            _ => {
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.active.get(&session_id).is_some_and(|p| p.pid == pid) {
                        guard.active.remove(&session_id);
                    }
                }
                self.emit_prompt_event(ServerEvent::SessionInterrupted {
                    session_id,
                    ok: false,
                    detail: "process already exited".to_string(),
                })
            }
        }
    }

    pub async fn steer_session(
        self: &Arc<Self>,
        session_id: String,
        agent: AgentKind,
        cwd: Option<String>,
        text: String,
        options: Option<SessionOptions>,
    ) -> ServerEvent {
        if text.trim().is_empty() {
            return self.emit_prompt_event(ServerEvent::PromptStatus {
                session_id,
                message_id: String::new(),
                status: "failed".to_string(),
                detail: "prompt text is empty".to_string(),
            });
        }

        let message_id = format!("q-{}-{}", now_ms(), self.next_seq());
        // A live `agy --input-format stream-json` process takes a new user frame at any time,
        // even mid-turn or while a background tool runs. Queueing it behind the turn is what
        // made Antigravity chats look stuck: the frame only left the queue when the turn ended.
        if agent == AgentKind::Antigravity && self.session_accepts_live_stdin(&session_id) {
            match self.dispatch_prompt_internal(
                &session_id,
                agent,
                cwd.as_deref(),
                &text,
                false,
                options.as_ref(),
            ) {
                Ok(detail) => {
                    return self.emit_prompt_event(ServerEvent::PromptStatus {
                        session_id,
                        message_id,
                        status: "sent".to_string(),
                        detail,
                    });
                }
                Err(err) => {
                    return self.emit_prompt_event(ServerEvent::PromptStatus {
                        session_id,
                        message_id,
                        status: "failed".to_string(),
                        detail: err.to_string(),
                    });
                }
            }
        }

        let enqueue_result: Option<Result<(), String>> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.active.get(&session_id).is_some_and(|p| p.busy) {
                let q = guard.queues.entry(session_id.clone()).or_default();
                if q.len() >= MAX_QUEUED_PROMPTS_PER_SESSION {
                    Some(Err(format!(
                        "session prompt queue full (max {MAX_QUEUED_PROMPTS_PER_SESSION})"
                    )))
                } else {
                    q.push_back(QueuedPrompt {
                        message_id: message_id.clone(),
                        agent,
                        cwd: cwd.clone(),
                        text: text.clone(),
                        options: options.clone(),
                    });
                    Some(Ok(()))
                }
            } else {
                None
            }
        };

        match enqueue_result {
            Some(Ok(())) => self.emit_prompt_event(ServerEvent::PromptStatus {
                session_id,
                message_id,
                status: "queued".to_string(),
                detail: "queued behind active turn".to_string(),
            }),
            Some(Err(reason)) => self.emit_prompt_event(ServerEvent::PromptStatus {
                session_id,
                message_id,
                status: "failed".to_string(),
                detail: reason,
            }),
            None => {
                match self.dispatch_prompt_internal(
                    &session_id,
                    agent,
                    cwd.as_deref(),
                    &text,
                    false,
                    options.as_ref(),
                ) {
                    Ok(detail) => self.emit_prompt_event(ServerEvent::PromptStatus {
                        session_id,
                        message_id,
                        status: "sent".to_string(),
                        detail,
                    }),
                    Err(err) => self.emit_prompt_event(ServerEvent::PromptStatus {
                        session_id,
                        message_id,
                        status: "failed".to_string(),
                        detail: err.to_string(),
                    }),
                }
            }
        }
    }

    pub fn cancel_queued_prompt(&self, session_id: String, message_id: String) -> ServerEvent {
        let removed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(q) = guard.queues.get_mut(&session_id) {
                if let Some(pos) = q.iter().position(|p| p.message_id == message_id) {
                    q.remove(pos);
                    if q.is_empty() {
                        guard.queues.remove(&session_id);
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };

        if removed {
            self.emit_prompt_event(ServerEvent::PromptStatus {
                session_id,
                message_id,
                status: "cancelled".to_string(),
                detail: "removed from queue".to_string(),
            })
        } else {
            self.emit_prompt_event(ServerEvent::PromptStatus {
                session_id,
                message_id,
                status: "not_found".to_string(),
                detail: "prompt not queued or already dispatched".to_string(),
            })
        }
    }

    fn resolve_session_source_path(
        &self,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
    ) -> PathBuf {
        match agent {
            AgentKind::Shell => PathBuf::from(format!("tmux:{session_id}")),
            AgentKind::Antigravity => {
                let meta = MetadataStore::load(&self.home);
                let recorded = meta
                    .get(session_id)
                    .and_then(|e| e.source_path.clone())
                    .map(PathBuf::from)
                    .filter(|p| p.is_file());
                recorded.unwrap_or_else(|| hosted_history_path(&self.home, session_id))
            }
            AgentKind::Claude => {
                let sanitized = sanitize_claude_project_dir(cwd.unwrap_or("."));
                self.home
                    .join(".claude")
                    .join("projects")
                    .join(sanitized)
                    .join(format!("{session_id}.jsonl"))
            }
            AgentKind::Pi | AgentKind::Cursor => {
                if let Some(path) = MetadataStore::load(&self.home)
                    .get(session_id)
                    .and_then(|m| m.source_path.as_ref())
                    .map(PathBuf::from)
                {
                    return path;
                }
                let provider = crate::providers::provider_for(agent);
                let keep = |path: &Path, _: i64| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|stem| {
                            stem == session_id || stem.ends_with(&format!("_{session_id}"))
                        })
                };
                provider
                    .discover_paths(&self.home, 1, &keep)
                    .into_iter()
                    .next()
                    .map(|p| p.0)
                    .unwrap_or_else(|| {
                        self.home
                            .join(".multibot")
                            .join(if agent == AgentKind::Pi {
                                "pi"
                            } else {
                                "cursor"
                            })
                            .join(format!("{session_id}.jsonl"))
                    })
            }
            AgentKind::Codex => MetadataStore::load(&self.home)
                .get(session_id)
                .and_then(|m| m.source_path.as_ref())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    self.home
                        .join(".codex")
                        .join("sessions")
                        .join(format!("rollout-{session_id}.jsonl"))
                }),
        }
    }
}

pub fn validate_cwd(cwd: &str) -> Result<(), String> {
    if cwd.trim().is_empty() || cwd.contains('\0') {
        return Err(format!("Invalid working directory: {cwd}"));
    }
    let path = Path::new(cwd);
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(format!("Working directory must not contain '..': {cwd}"));
        }
    }
    if !path.is_dir() {
        return Err(format!("Working directory does not exist: {cwd}"));
    }
    Ok(())
}

pub fn sanitize_title(raw: &str) -> Option<String> {
    let scrubbed = strip_base64_cow(raw);
    let stripped: String = scrubbed.chars().filter(|c| !c.is_control()).collect();
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_SESSION_TITLE_CHARS).collect())
}

fn spawn_with_retry(cmd: &mut Command) -> std::io::Result<Child> {
    // A concurrent fork can briefly retain a writable descriptor to an executable script.
    for _ in 0..10 {
        match cmd.spawn() {
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
    cmd.spawn()
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
