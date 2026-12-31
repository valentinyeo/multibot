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
    AgentKind, EffortLevel, LocalWindowsShell, PermissionDecision, PermissionLevel,
    PermissionPrompt, QueuedPromptSummary, ServerEvent, SessionOptions, SessionSummary, ToolStatus,
    model_family, strip_antigravity_effort_suffix,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

pub const MAX_QUEUED_PROMPTS_PER_SESSION: usize = 20;
pub const MAX_SESSION_TITLE_CHARS: usize = 63;
/// Why a prompt waits on a stream-json `agy` whose reply landed but whose turn is still open.
const AGY_BACKGROUND_WAIT: &str =
    "waiting for Antigravity background work to finish; it reads new messages once that ends";

/// Why a prompt waits on a hub that a newer binary is about to replace.
const RETIRING_WAIT: &str = "hub upgrading; queued for new daemon";

mod agy_acp;
mod antigravity;
mod args;
mod codex_app_server;
mod dispatch;
mod external_claude;
mod harness_rename;
mod interrupt;
mod model_upgrade;
mod permissions;
pub(crate) mod platform;
mod queue_store;
mod remote_control;
mod rewind;
mod rooms;
mod rpc;
use permissions::PendingPermission;
mod sessions;
mod shell;
mod stream;
mod turn_ownership;
mod watchdog;

use args::*;
pub(crate) use args::{agent_binary_name, is_binary_installed, resolve_binary_with_path};
use model_upgrade::LiveOptions;
#[cfg(all(test, unix))]
use shell::switch_shell_client_at;
#[cfg(test)]
use shell::validate_client_tty;
#[cfg(test)]
pub use stream::AgyTurnSignal;
pub use stream::apply_agy_stream_output;
use stream::{append_agy_user_row, append_codex_user_row, read_harness_output};

struct ActiveProcess {
    options: SessionOptions,
    pid: u32,
    cwd: Option<String>,
    source_path: PathBuf,
    stdin_tx: Option<mpsc::UnboundedSender<String>>,
    /// The agent is producing this turn's reply.
    busy: bool,
    /// `agy` has not emitted `event == "result"` yet, so its stdin is not being read.
    ///
    /// The CLI only reads the next stream-json frame from stdin once the active turn ends and
    /// emits `result`; writing earlier lands in an unread pipe buffer and is lost.
    awaiting_result: bool,
    interrupted: bool,
    /// An `agy acp` or `codex app-server` host. Its `stdin_tx` takes the same user frames, which
    /// the driver sends as its own prompt; Stop also sends its cancel first, and Force Send cancels
    /// just the open turn so the host stays warm.
    acp: bool,
    /// Force Send asked this ACP host to cancel its turn in process. The token tells one steer's
    /// fallback timer from a later one on the same warm host.
    cancelling: Option<u64>,
    /// When this host ran out of work: `None` during a turn, and after one that left a tool call
    /// running. Only `agy acp` hosts are unloaded by it.
    idle_since: Option<tokio::time::Instant>,
    /// The agent has taken this turn's prompt: it came in argv, reached a stdin the agent reads
    /// from boot, or the host answered after reading it. Stopping the turn earlier loses it.
    prompt_delivered: bool,
}

enum ActiveSlot {
    Starting { token: u64 },
    Running(ActiveProcess),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveTurn {
    Starting(u64),
    Running(u32),
}

impl ActiveSlot {
    fn turn(&self) -> ActiveTurn {
        match self {
            Self::Starting { token } => ActiveTurn::Starting(*token),
            Self::Running(p) => ActiveTurn::Running(p.pid),
        }
    }

    fn running(&self) -> Option<&ActiveProcess> {
        match self {
            Self::Running(p) => Some(p),
            Self::Starting { .. } => None,
        }
    }

    fn running_mut(&mut self) -> Option<&mut ActiveProcess> {
        match self {
            Self::Running(p) => Some(p),
            Self::Starting { .. } => None,
        }
    }

    fn busy(&self) -> bool {
        match self {
            Self::Starting { .. } => true,
            Self::Running(p) => p.busy || p.awaiting_result || p.interrupted,
        }
    }

    /// A turn Force Send may still stop: open, and not already stopping.
    fn steerable(&self) -> bool {
        self.busy()
            && !self
                .running()
                .is_some_and(|p| p.interrupted || p.cancelling.is_some())
    }

    fn prompt_delivered(&self) -> bool {
        self.running().is_some_and(|p| p.prompt_delivered)
    }
}

enum PreparedDispatch {
    Launch {
        token: u64,
        previous: Option<ActiveProcess>,
    },
    Live {
        tx: mpsc::UnboundedSender<String>,
        path: PathBuf,
        pid: u32,
        cwd: Option<String>,
        agent: AgentKind,
        /// The host's idle clock, put back when the prompt never reaches it.
        idle_since: Option<tokio::time::Instant>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QueuedPrompt {
    #[serde(default)]
    forcing: bool,
    /// This prompt already cost one `agy acp` relaunch, so its next failure is final.
    #[serde(default)]
    acp_retried: bool,
    message_id: String,
    agent: AgentKind,
    cwd: Option<String>,
    text: String,
    options: Option<SessionOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    room: Option<crate::rooms::RoomTurn>,
}

#[derive(Default)]
struct ProcessState {
    claude_full_access_disabled: bool,
    claude_effective_permissions: HashMap<String, PermissionLevel>,
    permissions: HashMap<(String, String), PendingPermission>,
    active: HashMap<String, ActiveSlot>,
    queues: HashMap<String, VecDeque<QueuedPrompt>>,
    /// In-flight prompts reserve the drain but are no longer persisted as waiting work.
    dispatching: HashMap<String, QueuedPrompt>,
    /// Force Sends waiting for their target turn to take its prompt before stopping it.
    deferred_steers: HashMap<String, interrupt::DeferredSteer>,
    room_turns: HashMap<String, rooms::RoomCapture>,
    /// ACP hosts by pid whose reply landed while background work keeps their turn open.
    background_turns: HashSet<u32>,
    /// The Antigravity login each running `agy acp` host started with, by pid.
    agy_logins: HashMap<u32, Option<agy_acp::LoginStamp>>,
    /// What each unloaded `agy acp` host ran with, by chat, so a prompt that names no options
    /// starts the next host on the same model.
    agy_unloaded_options: HashMap<String, SessionOptions>,
    watchdogs: HashMap<String, watchdog::AuthQuotaWatchdog>,
    pub(crate) cached_telemetry: HashMap<
        String,
        (
            Vec<multibot_proto::SubworkerInfo>,
            Option<multibot_proto::BoardPulse>,
        ),
    >,
}

pub struct ProcessManager {
    home: PathBuf,
    out_tx: mpsc::UnboundedSender<ServerEvent>,
    state: Arc<Mutex<ProcessState>>,
    remote_control: remote_control::RemoteControl,
    seq: AtomicU64,
    /// A connected client asked for `PromptQueueSnapshot` events in its `Hello`.
    queue_snapshots: AtomicBool,
    /// A newer binary is waiting to take over. Written and read under the `state` lock, so once
    /// it is set no turn can start. It never goes back to false.
    retiring: AtomicBool,
    #[cfg(test)]
    test_bin_override: Mutex<Option<PathBuf>>,
    #[cfg(test)]
    test_launch_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// `Some` forces the `agy acp` capability answer; `None` probes the binary as in production.
    #[cfg(test)]
    test_agy_acp: Mutex<Option<bool>>,
    /// `Some` forces the `codex app-server` capability answer; `None` probes the binary.
    #[cfg(test)]
    test_codex_app_server: Mutex<Option<bool>>,
    /// `Some` shortens how long a Force Send waits for `agy acp` to cancel its turn.
    #[cfg(test)]
    test_steer_cancel_grace: Mutex<Option<Duration>>,
    /// `Some` shortens how long an idle `agy acp` host stays loaded.
    #[cfg(test)]
    test_agy_acp_idle_ttl: Mutex<Option<Duration>>,
}

impl ProcessManager {
    pub fn new(home: PathBuf, out_tx: mpsc::UnboundedSender<ServerEvent>) -> Arc<Self> {
        // Prompts queued before a daemon upgrade or restart are still on disk. Loading them
        // here keeps them for the next dispatch instead of dropping them on the floor.
        let queues = queue_store::load_all(&home);
        Arc::new(Self {
            home,
            out_tx,
            state: Arc::new(Mutex::new(ProcessState {
                claude_full_access_disabled: false,
                claude_effective_permissions: HashMap::new(),
                permissions: HashMap::new(),
                active: HashMap::new(),
                queues,
                dispatching: HashMap::new(),
                deferred_steers: HashMap::new(),
                room_turns: HashMap::new(),
                background_turns: HashSet::new(),
                agy_logins: HashMap::new(),
                agy_unloaded_options: HashMap::new(),
                watchdogs: HashMap::new(),
                cached_telemetry: HashMap::new(),
            })),
            // Tests opt in with a stub; existing session tests must never run real Claude.
            remote_control: remote_control::RemoteControl::new(
                !cfg!(test)
                    && remote_control::enabled(
                        std::env::var("MULTIBOT_DISABLE_CLAUDE_REMOTE_CONTROL")
                            .ok()
                            .as_deref(),
                        std::env::var("ANTHROPIC_BASE_URL").ok().as_deref(),
                    ),
            ),
            seq: AtomicU64::new(1),
            queue_snapshots: AtomicBool::new(false),
            retiring: AtomicBool::new(false),
            #[cfg(test)]
            test_bin_override: Mutex::new(None),
            #[cfg(test)]
            test_launch_hook: Mutex::new(None),
            #[cfg(test)]
            test_agy_acp: Mutex::new(None),
            #[cfg(test)]
            test_codex_app_server: Mutex::new(None),
            #[cfg(test)]
            test_steer_cancel_grace: Mutex::new(None),
            #[cfg(test)]
            test_agy_acp_idle_ttl: Mutex::new(None),
        })
    }

    #[cfg(test)]
    fn set_test_agy_acp(&self, force: Option<bool>) {
        *self.test_agy_acp.lock().unwrap_or_else(|e| e.into_inner()) = force;
    }

    #[cfg(all(test, unix))]
    fn set_test_codex_app_server(&self, force: Option<bool>) {
        *self
            .test_codex_app_server
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = force;
    }

    #[cfg(test)]
    pub(crate) fn set_test_bin_override(&self, path: Option<PathBuf>) {
        *self
            .test_bin_override
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = path;
    }

    fn resolve_agent_binary(&self, bin_name: &str) -> PathBuf {
        #[cfg(test)]
        {
            let hook = self.test_launch_hook.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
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

    pub(crate) fn event_sender(&self) -> mpsc::UnboundedSender<ServerEvent> {
        self.out_tx.clone()
    }

    pub async fn shutdown(&self) {
        self.remote_control.stop_all().await;
        self.shutdown_idle_hosts();
    }

    pub fn shutdown_idle_hosts(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active.retain(|_, slot| {
            let Some(process) = slot.running_mut() else {
                return true;
            };
            if !process.busy && !process.awaiting_result && process.stdin_tx.is_some() {
                process.stdin_tx.take();
                platform::terminate_pid_sync(process.pid);
                false
            } else {
                true
            }
        });
    }

    fn multibot_bin(&self) -> PathBuf {
        std::env::current_exe().unwrap_or_else(|_| self.home.join(".multibot/multibotd"))
    }

    /// Dispatches prompts that survived in `~/.multibot/queues/` across a restart.
    ///
    /// Called once when the daemon starts serving. A prompt leaves disk only once its dispatch
    /// succeeded or was reported failed, so a crash mid-dispatch never loses it.
    pub fn resume_persisted_queues(self: &Arc<Self>) {
        let pending: Vec<String> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .queues
                .iter()
                .filter(|(id, queue)| !queue.is_empty() && !guard.active.contains_key(*id))
                .map(|(id, _)| id.clone())
                .collect()
        };
        for session_id in pending {
            self.drain_next_queued(&session_id);
        }
    }

    /// Starts sending `PromptQueueSnapshot` events, once a client says it understands them.
    pub fn enable_queue_snapshots(&self) {
        self.queue_snapshots.store(true, Ordering::Relaxed);
    }

    /// Sends the authoritative list of prompts still waiting for `session_id`. The in-flight
    /// prompt is left out: it already left the queue, and its `sent` or `failed` status follows.
    fn publish_queue_snapshot(&self, state: &ProcessState, session_id: &str) {
        if !self.queue_snapshots.load(Ordering::Relaxed) {
            return;
        }
        let items = state
            .queues
            .get(session_id)
            .into_iter()
            .flatten()
            .filter(|prompt| !prompt.forcing)
            .map(|prompt| QueuedPromptSummary {
                message_id: prompt.message_id.clone(),
                preview: multibot_proto::queued_prompt_preview(&prompt.text),
                text: Some(prompt.text.clone()),
            })
            .collect();
        let _ = self.out_tx.send(ServerEvent::PromptQueueSnapshot {
            session_id: session_id.into(),
            items,
        });
    }

    /// Saves only waiting work before publishing it, so a restart cannot replay an in-flight send.
    fn persist_queue(&self, state: &ProcessState, session_id: &str) {
        if let Err(err) = self.try_persist_queue(state, session_id) {
            eprintln!("failed to persist prompt queue for {session_id}: {err:#}");
        }
    }

    fn try_persist_queue(&self, state: &ProcessState, session_id: &str) -> Result<()> {
        let prompts = state.queues.get(session_id).cloned().unwrap_or_default();
        let saved = queue_store::save(&self.home, session_id, &prompts);
        self.publish_queue_snapshot(state, session_id);
        saved
    }

    /// Saves a prompt that was just queued. A retiring hub exits without its memory, so there a
    /// prompt that did not reach disk is refused instead of accepted and lost.
    fn persist_new_prompt(
        &self,
        state: &mut ProcessState,
        session_id: &str,
        message_id: &str,
    ) -> Result<()> {
        let Err(err) = self.try_persist_queue(state, session_id) else {
            return Ok(());
        };
        if !self.is_retiring() {
            eprintln!("failed to persist prompt queue for {session_id}: {err:#}");
            return Ok(());
        }
        if let Some(queue) = state.queues.get_mut(session_id) {
            queue.retain(|prompt| prompt.message_id != message_id);
        }
        self.publish_queue_snapshot(state, session_id);
        Err(err.context("hub upgrading and the prompt could not be saved; send it again"))
    }

    fn prune_delivered_queued_prompts(&self, state: &mut ProcessState, session_id: &str) {
        let Some(prompt) = state.queues.get(session_id).and_then(|queue| queue.front()) else {
            return;
        };
        // Its first attempt is the row in the history, and that one was never answered.
        if prompt.acp_retried {
            return;
        }
        let path = state
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .map(|process| process.source_path.clone())
            .unwrap_or_else(|| {
                self.resolve_session_source_path(session_id, prompt.agent, prompt.cwd.as_deref())
            });
        let Ok(page) =
            crate::providers::read_history_page(prompt.agent, &path, None, None, Some(16), None)
        else {
            return;
        };
        let Some(message) = page
            .messages
            .iter()
            .rev()
            .find(|message| message.role == multibot_proto::MessageRole::User)
        else {
            return;
        };
        let mut delivered = None;
        if let Some(queue) = state.queues.get_mut(session_id) {
            queue.retain(|prompt| {
                // Full prompts, unlike tray previews, distinguish separate routed turns.
                if delivered.is_none()
                    && !prompt.acp_retried
                    && prompt
                        .text
                        .split_whitespace()
                        .eq(message.text.split_whitespace())
                    && multibot_proto::queued_prompt_matches_message(
                        &prompt.message_id,
                        &prompt.text,
                        message,
                        true,
                    )
                {
                    delivered = Some(prompt.message_id.clone());
                    false
                } else {
                    true
                }
            });
        }
        if let Some(message_id) = delivered {
            if state.queues.get(session_id).is_some_and(VecDeque::is_empty) {
                state.queues.remove(session_id);
            }
            self.persist_queue(state, session_id);
            let _ = self.out_tx.send(ServerEvent::PromptStatus {
                session_id: session_id.into(),
                message_id,
                status: "sent".into(),
                detail: "already present in chat history".into(),
                preview: None,
            });
        }
    }

    pub fn active_session_ids(&self) -> HashSet<String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active
            .iter()
            .filter(|(_, p)| p.busy())
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn active_session_pids(&self) -> HashMap<String, u32> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active
            .iter()
            .filter_map(|(id, slot)| slot.running().map(|p| (id.clone(), p.pid)))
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
            .chain(
                guard
                    .watchdogs
                    .iter()
                    .filter(|(_, w)| w.blocked_reason.is_some())
                    .map(|(id, _)| id),
            )
            .cloned()
            .collect()
    }

    pub fn has_live_work(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active.values().any(ActiveSlot::busy)
            || !state.dispatching.is_empty()
            || state.queues.values().any(|queue| !queue.is_empty())
    }

    /// Whether a turn is running or launching. Waiting prompts do not count: they are on disk,
    /// and the hub that takes over sends them.
    pub fn has_active_turns(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active.values().any(ActiveSlot::busy) || !state.dispatching.is_empty()
    }

    /// Stops this hub from starting turns, so it can exit once the running ones end. Prompts
    /// that arrive from now on wait on disk for the hub that takes over.
    #[cold]
    #[inline(never)]
    pub fn begin_retiring(&self) {
        let _state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.retiring.store(true, Ordering::Relaxed);
    }

    pub fn is_retiring(&self) -> bool {
        self.retiring.load(Ordering::Relaxed)
    }

    pub fn replay_queued_prompts(&self, session_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.prune_delivered_queued_prompts(&mut state, session_id);
        let detail = self.queued_detail(&state, session_id);
        if let Some(queue) = state.queues.get(session_id) {
            for prompt in queue {
                let _ = self.out_tx.send(ServerEvent::PromptStatus {
                    session_id: session_id.into(),
                    message_id: prompt.message_id.clone(),
                    status: if prompt.forcing { "forcing" } else { "queued" }.into(),
                    detail: if prompt.forcing {
                        "interrupting active turn"
                    } else {
                        detail
                    }
                    .into(),
                    preview: Some(multibot_proto::queued_prompt_preview(&prompt.text)),
                });
            }
        }
        // Even an empty snapshot matters: it clears rows a client kept from a missed event.
        self.publish_queue_snapshot(&state, session_id);
    }

    /// Tells the desktop once per turn why queued prompts wait: the stream-json `agy` answered,
    /// but background work keeps its turn open and its stdin unread.
    fn announce_background_wait(&self, session_id: &str) {
        let waiting: Vec<(String, String)> = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .queues
                .get(session_id)
                .map(|queue| {
                    queue
                        .iter()
                        .filter(|p| !p.forcing)
                        .map(|p| {
                            (
                                p.message_id.clone(),
                                multibot_proto::queued_prompt_preview(&p.text),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        for (message_id, preview) in waiting {
            let _ = self.out_tx.send(ServerEvent::PromptStatus {
                session_id: session_id.into(),
                message_id,
                status: "queued".into(),
                detail: AGY_BACKGROUND_WAIT.into(),
                preview: Some(preview),
            });
        }
    }

    pub fn is_session_busy(&self, session_id: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.active.get(session_id).is_some_and(ActiveSlot::busy)
    }

    /// Whether `session_id` has a live `agy` process whose stdin is still open.
    ///
    /// `busy` is about the turn, not about whether the process can take another message. A
    /// hosted `agy` keeps reading stdin after its turn ends and while background tools run.
    #[cfg(all(test, unix))]
    fn session_accepts_live_stdin(&self, session_id: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .is_some_and(|p| !p.interrupted && p.stdin_tx.is_some())
    }

    /// Whether an automated turn could start right now without queueing behind, or talking over,
    /// a running turn, waiting prompts, an open approval or a chat paused on login or quota.
    pub(crate) fn is_free_for_background_turn(&self, session_id: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        !self.is_retiring()
            && !state.active.get(session_id).is_some_and(ActiveSlot::busy)
            && !state.dispatching.contains_key(session_id)
            && state.queues.get(session_id).is_none_or(VecDeque::is_empty)
            && !state.permissions.keys().any(|(id, _)| id == session_id)
            && state
                .watchdogs
                .get(session_id)
                .is_none_or(|w| w.blocked_reason.is_none())
    }

    fn queued_detail(&self, state: &ProcessState, session_id: &str) -> &'static str {
        if self.is_retiring() {
            return RETIRING_WAIT;
        }
        let background = state
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .is_some_and(|p| p.awaiting_result && !p.busy && !p.interrupted);
        if background {
            AGY_BACKGROUND_WAIT
        } else {
            "queued behind active turn"
        }
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) async fn send_prompt(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        options: Option<SessionOptions>,
        room: Option<crate::rooms::RoomTurn>,
    ) -> Result<(String, Option<String>)> {
        if !text.trim().is_empty() && room.is_none() {
            self.resume_after_human_prompt(session_id);
        }
        self.send_background_prompt(session_id, agent, cwd, text, options, room)
            .await
    }

    pub(crate) async fn send_background_prompt(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        options: Option<SessionOptions>,
        room: Option<crate::rooms::RoomTurn>,
    ) -> Result<(String, Option<String>)> {
        if text.trim().is_empty() {
            return Err(anyhow!("prompt text is empty"));
        }
        let result =
            self.submit_prompt_scoped(session_id, agent, cwd, text, false, options.as_ref(), room);
        if result.as_ref().is_ok_and(|(_, queued)| queued.is_none()) {
            self.notify_session_working(session_id, true);
        }
        result
    }

    // Selection, queueing, and launch reservation all happen under the caller's lock.
    fn prepare_dispatch(
        &self,
        state: &mut ProcessState,
        session_id: &str,
        agent: AgentKind,
        options: Option<&SessionOptions>,
    ) -> Option<PreparedDispatch> {
        if let Some(slot) = state.active.get_mut(session_id) {
            if let Some(p) = slot.running_mut() {
                // Only a host that keeps reading stdin can take the next turn live: an `agy acp`
                // or a `codex app-server` one. A one-shot `codex exec` cannot.
                let live = !p.interrupted
                    && (agent == AgentKind::Antigravity
                        || (agent == AgentKind::Codex && p.acp));
                let live_options = if live && agent == AgentKind::Antigravity {
                    let idle = !p.busy
                        && !p.awaiting_result
                        && !state.background_turns.contains(&p.pid);
                    if idle && agy_acp::login_changed(&self.home, state.agy_logins.get(&p.pid)) {
                        LiveOptions::UpgradeDue
                    } else {
                        self.live_antigravity_options(session_id, &p.options, options, idle)
                    }
                } else if options.is_none_or(|o| o == &p.options) {
                    LiveOptions::Same
                } else {
                    LiveOptions::Changed
                };
                // `agy` only reads stdin once the active turn emitted `result`. Writing
                // earlier fills an unread pipe buffer and loses the message.
                if live
                    && live_options == LiveOptions::Same
                    && let Some(tx) = p.stdin_tx.clone()
                {
                    if p.busy || p.awaiting_result {
                        return None;
                    }
                    p.busy = true;
                    let idle_since = p.idle_since.take();
                    p.prompt_delivered = false;
                    // A new turn on the same pid: a steer aimed at the last one is stale.
                    state.deferred_steers.remove(session_id);
                    state
                        .watchdogs
                        .entry(session_id.into())
                        .or_default()
                        .completed_turn = None;
                    // An `agy` turn ends with its `result` frame, and only then does it read
                    // stdin again. A persistent host answers as its own request instead.
                    p.awaiting_result = !p.acp;
                    return Some(PreparedDispatch::Live {
                        tx,
                        path: p.source_path.clone(),
                        pid: p.pid,
                        cwd: p.cwd.clone(),
                        agent,
                        idle_since,
                    });
                }
                // An option change replaces a live host even mid-turn so the next turn uses
                // the new settings. Every other running turn keeps the prompt in the queue. A
                // newer model release only replaces an idle host.
                if slot.busy() && !(live && live_options == LiveOptions::Changed) {
                    return None;
                }
            } else if slot.busy() {
                // A launch is already in flight and will host this turn.
                return None;
            }
        }
        let watchdog = state.watchdogs.entry(session_id.into()).or_default();
        watchdog.completed_turn = None;
        watchdog.agent = Some(agent);
        state.deferred_steers.remove(session_id);
        let token = self.next_seq();
        let previous = state
            .active
            .insert(session_id.into(), ActiveSlot::Starting { token })
            .and_then(|slot| match slot {
                ActiveSlot::Running(p) => Some(p),
                _ => None,
            });
        Some(PreparedDispatch::Launch { token, previous })
    }

    fn submit_prompt(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        is_new: bool,
        options: Option<&SessionOptions>,
    ) -> Result<(String, Option<String>)> {
        self.submit_prompt_scoped(session_id, agent, cwd, text, is_new, options, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_prompt_scoped(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        is_new: bool,
        options: Option<&SessionOptions>,
        room: Option<crate::rooms::RoomTurn>,
    ) -> Result<(String, Option<String>)> {
        if ArchiveStore::load(&self.home).is_archived(session_id) {
            return Err(anyhow!("Session is archived; unarchive it before sending"));
        }
        validate_options(agent, options)?;
        let prepared = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let interrupted = state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.interrupted);
            // Prompts already waiting go first, even when the chat looks idle (right after a
            // restart or a turn end, before the drain ran). Only an interrupt may steer ahead.
            let backlog = !interrupted
                && (state.dispatching.contains_key(session_id)
                    || state.queues.get(session_id).is_some_and(|q| !q.is_empty()));
            let blocked = state
                .watchdogs
                .get(session_id)
                .is_some_and(|w| w.blocked_reason.is_some());
            let prepared = if backlog || blocked || self.is_retiring() {
                None
            } else {
                self.prepare_dispatch(&mut state, session_id, agent, options)
            };
            match prepared {
                Some(prepared) => {
                    self.reserve_room_turn(&mut state, session_id, agent, cwd, room);
                    prepared
                }
                None => {
                    let queue = state.queues.entry(session_id.into()).or_default();
                    if queue.len() >= MAX_QUEUED_PROMPTS_PER_SESSION {
                        return Err(anyhow!(
                            "session prompt queue full (max {MAX_QUEUED_PROMPTS_PER_SESSION})"
                        ));
                    }
                    let message_id = format!("q-{}-{}", now_ms(), self.next_seq());
                    let prompt = QueuedPrompt {
                        forcing: false,
                        acp_retried: false,
                        message_id: message_id.clone(),
                        agent,
                        cwd: cwd.map(String::from),
                        text: text.into(),
                        options: options.cloned(),
                        room,
                    };
                    if interrupted {
                        let at = queue.iter().take_while(|p| p.forcing).count();
                        queue.insert(at, prompt);
                    } else {
                        queue.push_back(prompt);
                    }
                    self.persist_new_prompt(&mut state, session_id, &message_id)?;
                    let drain_backlog =
                        backlog && !state.active.get(session_id).is_some_and(ActiveSlot::busy);
                    let detail = self.queued_detail(&state, session_id);
                    drop(state);
                    if drain_backlog {
                        self.drain_next_queued(session_id);
                    }
                    return Ok((detail.into(), Some(message_id)));
                }
            }
        };
        let result = self.dispatch_prepared(
            session_id, agent, cwd, text, is_new, options, prepared, true,
        );
        result.map(|detail| (detail, None))
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_prepared(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        is_new: bool,
        options: Option<&SessionOptions>,
        prepared: PreparedDispatch,
        drain_on_error: bool,
    ) -> Result<String> {
        let room_turn = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .room_turns
            .get(session_id)
            .map(|capture| capture.turn.clone());
        let refreshed = room_turn
            .as_ref()
            // A turn another VPS owns has no room here: its prompt was rendered on that host and
            // must arrive exactly as delivered.
            .filter(|turn| turn.reply_to_peer.is_none())
            .map(|turn| crate::rooms::RoomStore::new(&self.home).prompt(turn))
            .transpose();
        let refreshed = match refreshed {
            Ok(prompt) => prompt,
            Err(error) => {
                let mut idle_pid = None;
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.room_turns.remove(session_id);
                match &prepared {
                    PreparedDispatch::Launch { token, .. } if matches!(state.active.get(session_id), Some(ActiveSlot::Starting { token: current }) if current == token) =>
                    {
                        state.active.remove(session_id);
                    }
                    PreparedDispatch::Live {
                        pid, idle_since, ..
                    } => {
                        if let Some(p) = state
                            .active
                            .get_mut(session_id)
                            .and_then(ActiveSlot::running_mut)
                            && p.pid == *pid
                        {
                            p.busy = false;
                            p.awaiting_result = false;
                            p.idle_since = *idle_since;
                            idle_pid = Some(*pid);
                        }
                    }
                    _ => {}
                }
                drop(state);
                if drain_on_error {
                    self.drain_next_queued(session_id);
                }
                if let Some(pid) = idle_pid {
                    self.arm_agy_acp_idle_unload(session_id, pid);
                }
                return Err(error);
            }
        };
        let text = refreshed.as_deref().unwrap_or(text);
        let (token, previous) = match prepared {
            PreparedDispatch::Launch { token, previous } => (token, previous),
            PreparedDispatch::Live {
                tx,
                path,
                pid,
                cwd: proc_cwd,
                agent: live_agent,
                ..
            } => {
                let wire = serde_json::to_string(
                    &json!({"event":"user", "message":{"role":"user", "content":text}}),
                )? + "\n";
                if tx.send(wire).is_ok() {
                    if live_agent == AgentKind::Codex {
                        if path.starts_with(self.home.join(".multibot")) {
                            append_codex_user_row(&path, text)?;
                        }
                        return Ok(format!("dispatched codex app-server (pid {pid})"));
                    }
                    if path.starts_with(self.home.join(".multibot"))
                        && crate::providers::antigravity::resolve_transcript(
                            &self.home, session_id, &path,
                        ) == path
                    {
                        append_agy_user_row(
                            &path,
                            session_id,
                            cwd.or(proc_cwd.as_deref()),
                            text,
                            self.next_seq(),
                        )?;
                    }
                    return Ok(format!("dispatched agy stream-json (pid {pid})"));
                }
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if !state
                    .active
                    .get(session_id)
                    .and_then(ActiveSlot::running)
                    .is_some_and(|p| p.pid == pid)
                {
                    return Err(anyhow!("session stopped during launch"));
                }
                let token = self.next_seq();
                let previous = state
                    .active
                    .insert(session_id.into(), ActiveSlot::Starting { token });
                let previous = previous.and_then(|s| match s {
                    ActiveSlot::Running(p) => Some(p),
                    _ => None,
                });
                (token, previous)
            }
        };
        let unloaded_options = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .agy_unloaded_options
            .remove(session_id);
        let inherited_options = (agent == AgentKind::Antigravity)
            .then(|| previous.as_ref().map(|p| p.options.clone()).or(unloaded_options))
            .flatten();
        let options = options.or(inherited_options.as_ref());
        let was_working = previous.as_ref().is_some_and(|p| p.busy);
        let result = {
            if let Some(mut previous) = previous {
                previous.stdin_tx.take();
                platform::terminate_pid_sync(previous.pid);
            }
            self.dispatch_reserved(session_id, agent, cwd, text, is_new, options, token)
        };
        if result.is_err() {
            let removed = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(state.active.get(session_id), Some(ActiveSlot::Starting { token: current }) if *current == token)
                {
                    state.active.remove(session_id);
                    state.room_turns.remove(session_id);
                    true
                } else {
                    false
                }
            };
            if removed && drain_on_error {
                if was_working {
                    self.notify_session_working(session_id, false);
                }
                self.drain_next_queued(session_id);
            }
        }
        result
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

    #[allow(clippy::too_many_arguments)]
    fn dispatch_reserved(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        is_new_session: bool,
        options: Option<&SessionOptions>,
        token: u64,
    ) -> Result<String> {
        let handover = crate::continuity::load(&self.home, session_id)?;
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
            crate::continuity::prompt_for_session(&self.home, session_id, h, text)?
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
            token,
        )?;
        if first_turn {
            crate::continuity::update(&self.home, session_id, |h| h.started = true)?;
        }
        Ok(result)
    }

    fn promote_child(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        token: u64,
        process: ActiveProcess,
        mut child: Child,
    ) -> Result<Child> {
        let steer = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(state.active.get(session_id), Some(ActiveSlot::Starting { token: current }) if *current == token)
            {
                let _ = child.start_kill();
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
                return Err(anyhow!("session stopped during launch"));
            }
            let (pid, delivered) = (process.pid, process.prompt_delivered);
            state
                .active
                .insert(session_id.into(), ActiveSlot::Running(process));
            turn_ownership::record_active_child(&self.home, session_id, agent, pid);
            if let Some(steer) = state
                .deferred_steers
                .get_mut(session_id)
                .filter(|steer| steer.turn == ActiveTurn::Starting(token))
            {
                steer.turn = ActiveTurn::Running(pid);
            }
            if delivered {
                interrupt::take_deferred_steer(&mut state, session_id, pid)
            } else {
                None
            }
        };
        if let Some(steer) = steer {
            self.spawn_steer(session_id, steer);
        }
        Ok(child)
    }

    fn register_one_shot_child(
        self: &Arc<Self>,
        session_id: String,
        agent: AgentKind,
        cwd: Option<String>,
        source_path: PathBuf,
        child: Child,
        token: u64,
    ) -> Result<()> {
        let pid = child.id().unwrap_or(0);
        let mut child = self.promote_child(
            &session_id,
            agent,
            token,
            ActiveProcess {
                options: SessionOptions::default(),
                pid,
                cwd,
                source_path,
                stdin_tx: None,
                busy: true,
                awaiting_result: false,
                interrupted: false,
                acp: false,
                cancelling: None,
                idle_since: None,
                // One-shot agents take their prompt in argv.
                prompt_delivered: true,
            },
            child,
        )?;
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            let stderr = child.stderr.take();
            let stdout = child.stdout.take();
            let (status, stderr, stdout) = tokio::join!(
                child.wait(),
                async {
                    match stderr {
                        Some(stderr) => stream::read_codex_stderr(stderr).await,
                        None => None,
                    }
                },
                async {
                    match stdout {
                        Some(stdout) if mgr.has_room_turn(&session_id) => {
                            mgr.read_room_output(&session_id, pid, stdout).await
                        }
                        Some(stdout) => stream::read_error_output(stdout).await,
                        None => None,
                    }
                }
            );
            let detail = match (stdout, stderr) {
                (Some(stdout), Some(stderr)) => {
                    Some(format!("{stdout}\n{stderr}").chars().take(4095).collect())
                }
                (stdout, stderr) => stdout.or(stderr),
            };
            mgr.report_child_failure(&session_id, pid, status, detail);
            mgr.on_process_exit(&session_id, pid);
        });
        Ok(())
    }

    fn report_child_failure(
        &self,
        session_id: &str,
        pid: u32,
        status: std::io::Result<std::process::ExitStatus>,
        stderr: Option<String>,
    ) {
        let requires_turn_end = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .room_turns
            .get(session_id)
            .is_some_and(|capture| capture.turn.member.agent == AgentKind::Antigravity);
        self.finish_room_turn(
            session_id,
            pid,
            status.as_ref().is_ok_and(|s| s.success()) && !requires_turn_end,
        );
        self.record_turn_outcome(
            session_id,
            pid,
            status.as_ref().is_ok_and(|s| s.success()),
            stderr.as_deref().unwrap_or(""),
        );
        if status.as_ref().is_ok_and(|s| s.success()) {
            return;
        }
        let failed_active = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .is_some_and(|p| p.pid == pid && !p.interrupted);
        if failed_active && !self.is_idle_agy_acp_host(session_id, pid) {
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
                preview: None,
            });
        }
    }

    fn on_process_exit(self: &Arc<Self>, session_id: &str, exited_pid: u32) {
        turn_ownership::clear_active_child(&self.home, session_id, exited_pid);
        let removed_matching = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.background_turns.remove(&exited_pid);
            guard.agy_logins.remove(&exited_pid);
            if guard
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == exited_pid)
            {
                guard.active.remove(session_id);
                guard.room_turns.remove(session_id);
                self.clear_permissions(&mut guard, session_id);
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
                if self.is_retiring() {
                    return;
                }
                if ArchiveStore::load(&self.home).is_archived(session_id) {
                    guard.queues.remove(session_id);
                    guard.dispatching.remove(session_id);
                    self.persist_queue(&guard, session_id);
                    return;
                }
                self.prune_delivered_queued_prompts(&mut guard, session_id);
                // A drain already dispatching this chat keeps draining once it finishes.
                if guard
                    .watchdogs
                    .get(session_id)
                    .is_some_and(|w| w.blocked_reason.is_some())
                    || guard.dispatching.contains_key(session_id)
                    || guard.active.get(session_id).is_some_and(ActiveSlot::busy)
                {
                    return;
                }
                let popped = guard.queues.get_mut(session_id).and_then(|q| q.pop_front());
                if guard.queues.get(session_id).is_some_and(|q| q.is_empty()) {
                    guard.queues.remove(session_id);
                }
                if let Some(qp) = &popped {
                    guard.dispatching.insert(session_id.into(), qp.clone());
                }
                self.persist_queue(&guard, session_id);
                popped.map(|qp| {
                    let prepared = self
                        .prepare_dispatch(&mut guard, session_id, qp.agent, qp.options.as_ref())
                        .expect("idle slot is dispatchable");
                    self.reserve_room_turn(
                        &mut guard,
                        session_id,
                        qp.agent,
                        qp.cwd.as_deref(),
                        qp.room.clone(),
                    );
                    (qp, prepared)
                })
            };

            let Some((qp, prepared)) = next else {
                return;
            };

            match self.dispatch_prepared(
                session_id,
                qp.agent,
                qp.cwd.as_deref(),
                &qp.text,
                false,
                qp.options.as_ref(),
                prepared,
                false,
            ) {
                Ok(detail) => {
                    self.notify_session_working(session_id, true);
                    let _ = self.out_tx.send(ServerEvent::PromptStatus {
                        session_id: session_id.to_string(),
                        message_id: qp.message_id,
                        status: "sent".to_string(),
                        detail,
                        preview: None,
                    });
                }
                Err(err) => {
                    let _ = self.out_tx.send(ServerEvent::PromptStatus {
                        session_id: session_id.to_string(),
                        message_id: qp.message_id,
                        status: "failed".to_string(),
                        detail: format!("{err:#}"),
                        preview: None,
                    });
                }
            }
            // Release the reservation so the next waiting prompt can drain.
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.dispatching.remove(session_id);
            self.persist_queue(&guard, session_id);
        }
    }

    fn emit_prompt_event(&self, event: ServerEvent) -> ServerEvent {
        let _ = self.out_tx.send(event.clone());
        event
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
                preview: None,
            });
        }

        self.resume_after_human_prompt(&session_id);
        let message_id = format!("q-{}-{}", now_ms(), self.next_seq());
        self.force_prompt(
            session_id,
            message_id.clone(),
            Some(QueuedPrompt {
                forcing: false,
                acp_retried: false,
                message_id,
                agent,
                cwd,
                text,
                options,
                room: None,
            }),
        )
        .await
    }

    pub async fn force_send_queued_prompt(
        self: &Arc<Self>,
        session_id: String,
        message_id: String,
    ) -> ServerEvent {
        self.resume_after_human_prompt(&session_id);
        self.force_prompt(session_id, message_id, None).await
    }

    async fn force_prompt(
        self: &Arc<Self>,
        session_id: String,
        message_id: String,
        new_prompt: Option<QueuedPrompt>,
    ) -> ServerEvent {
        let status = |status: &str, detail: String, preview| ServerEvent::PromptStatus {
            session_id: session_id.clone(),
            message_id: message_id.clone(),
            status: status.into(),
            detail,
            preview,
        };
        let (prompt, prepared, queued) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if ArchiveStore::load(&self.home).is_archived(&session_id) {
                return self.emit_prompt_event(status(
                    "failed",
                    "Session is archived; unarchive it before sending".into(),
                    None,
                ));
            }
            let mut prompt = if let Some(prompt) = new_prompt {
                if let Err(err) = validate_options(prompt.agent, prompt.options.as_ref()) {
                    return self.emit_prompt_event(status("failed", format!("{err:#}"), None));
                }
                if guard
                    .queues
                    .get(&session_id)
                    .is_some_and(|q| q.len() >= MAX_QUEUED_PROMPTS_PER_SESSION)
                {
                    return self.emit_prompt_event(status(
                        "failed",
                        "session prompt queue full".into(),
                        None,
                    ));
                }
                prompt
            } else {
                let prompt = guard.queues.get_mut(&session_id).and_then(|queue| {
                    let pos = queue.iter().position(|p| p.message_id == message_id)?;
                    queue.remove(pos)
                });
                let Some(prompt) = prompt else {
                    return self.emit_prompt_event(status(
                        "not_found",
                        "prompt not queued or already dispatched".into(),
                        None,
                    ));
                };
                prompt
            };
            let busy = guard.active.get(&session_id).is_some_and(ActiveSlot::busy)
                || guard.dispatching.contains_key(&session_id);
            if busy || self.is_retiring() {
                prompt.forcing = true;
                let preview = multibot_proto::queued_prompt_preview(&prompt.text);
                let agent = prompt.agent;
                let queue = guard.queues.entry(session_id.clone()).or_default();
                let insert_at = queue.iter().take_while(|p| p.forcing).count();
                queue.insert(insert_at, prompt);
                if let Err(err) = self.persist_new_prompt(&mut guard, &session_id, &message_id) {
                    return self.emit_prompt_event(status("failed", format!("{err:#}"), None));
                }
                // Publish before interrupting: the reaper can dispatch and emit `sent` immediately.
                let queued = self.emit_prompt_event(status(
                    "forcing",
                    if busy {
                        "interrupting active turn"
                    } else {
                        RETIRING_WAIT
                    }
                    .into(),
                    Some(preview),
                ));
                let target = guard
                    .active
                    .get(&session_id)
                    .filter(|slot| slot.steerable())
                    .map(|slot| (slot.turn(), slot.prompt_delivered()));
                // Stopping a turn before it took its prompt would lose that prompt.
                let interrupt = match target {
                    Some((turn, true)) => Some(turn),
                    Some((turn, false)) => {
                        self.defer_steer(&mut guard, &session_id, agent, turn);
                        None
                    }
                    None => None,
                };
                (None, None, Some((agent, queued, interrupt)))
            } else {
                let prepared = self
                    .prepare_dispatch(
                        &mut guard,
                        &session_id,
                        prompt.agent,
                        prompt.options.as_ref(),
                    )
                    .expect("idle slot is dispatchable");
                self.reserve_room_turn(
                    &mut guard,
                    &session_id,
                    prompt.agent,
                    prompt.cwd.as_deref(),
                    prompt.room.clone(),
                );
                guard.dispatching.insert(session_id.clone(), prompt.clone());
                self.persist_queue(&guard, &session_id);
                (Some(prompt), Some(prepared), None)
            }
        };
        if let Some((agent, queued, interrupt)) = queued {
            if let Some(turn) = interrupt {
                self.steer_turn(session_id.clone(), agent, turn).await;
            }
            // A cancelled launch or an already exited process may have no reaper left.
            self.drain_next_queued(&session_id);
            return queued;
        }
        let prompt = prompt.unwrap();
        let result = self.dispatch_prepared(
            &session_id,
            prompt.agent,
            prompt.cwd.as_deref(),
            &prompt.text,
            false,
            prompt.options.as_ref(),
            prepared.unwrap(),
            false,
        );
        let event = match result {
            Ok(detail) => {
                self.notify_session_working(&session_id, true);
                self.emit_prompt_event(status("sent", detail, None))
            }
            Err(err) => self.emit_prompt_event(status("failed", format!("{err:#}"), None)),
        };
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.dispatching.remove(&session_id);
            self.persist_queue(&guard, &session_id);
        }
        self.drain_next_queued(&session_id);
        event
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
                    self.persist_queue(&guard, &session_id);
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
                preview: None,
            })
        } else {
            self.emit_prompt_event(ServerEvent::PromptStatus {
                session_id,
                message_id,
                status: "not_found".to_string(),
                detail: "prompt not queued or already dispatched".to_string(),
                preview: None,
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
                    .filter(|p| p.is_file() || p.starts_with(self.home.join(".multibot")));
                recorded.unwrap_or_else(|| hosted_history_path(&self.home, session_id))
            }
            AgentKind::Claude => {
                let sanitized = sanitize_claude_project_dir(cwd.unwrap_or("."));
                if let Some(entry) = MetadataStore::load(&self.home).get(session_id) {
                    if let Some(source) = entry
                        .source_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|source| !source.is_empty())
                    {
                        return PathBuf::from(source);
                    }
                    if let Some(native) = entry
                        .native_session_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|native| !native.is_empty())
                    {
                        return self
                            .home
                            .join(".claude")
                            .join("projects")
                            .join(sanitized)
                            .join(format!("{native}.jsonl"));
                    }
                }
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
