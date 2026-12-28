pub mod activity;
pub mod antigravity;
pub mod claude;
pub(crate) mod claude_permissions;
pub mod codex;
pub mod cursor;
pub mod pi;
pub mod repo_favicon;
pub mod tmux;
pub mod win_shell;

use crate::server_workspaces::ServerWorkspaceIndex;
use anyhow::Result;
use multibot_proto::{
    AgentKind, ChatMessage, DiffBlock, EffortLevel, EscalationSignal, MessageBlock, MessageRole,
    PromptOption, PromptQuestion, SessionSummary, TodoItem, TodoStatus, TurnOrigin,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub use activity::LiveActivity;
pub use antigravity::AntigravityProvider;
pub use claude::ClaudeProvider;
pub use codex::CodexProvider;
pub use cursor::CursorProvider;
pub use pi::PiProvider;

pub const DEFAULT_HISTORY_MAX_BYTES: usize = 512 * 1024; // 512 KiB (PROJECT.md Feature #18)
pub const HARD_HISTORY_MAX_BYTES: usize = 512 * 1024; // 512 KiB page ceiling
pub const MAX_HISTORY_LINE_BYTES: usize = 256 * 1024; // 256 KiB single-record ceiling (aligned with SEARCH_MAX_LINE_BYTES)
pub const SUMMARY_HEADER_SCAN_BYTES: usize = 64 * 1024; // 64 KiB header metadata scan
pub const SUMMARY_TAIL_SCAN_BYTES: usize = 64 * 1024; // 64 KiB semantic tail scan
const SCRUB_CHUNK_BYTES: usize = 64 * 1024; // Fixed 64 KiB streaming scrub chunk
const RAW_BASE64_MIN_LEN: usize = 256; // Matches BASE64_RE `[A-Za-z0-9+/]{256,}={0,2}`
const DATA_URI_PREFIX_MAX_LEN: usize = 128; // Cap for `data:image/<subtype>;base64,` header
const OMITTED_MARKER: &[u8] = b"[image omitted]"; // JSON-safe ASCII replacement
const MAX_SCRUB_RAW_LINE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB per-line raw scrub ceiling
const MAX_RAW_SCAN_BYTES_PER_PAGE: u64 = 16 * 1024 * 1024; // 16 MiB latency ceiling per page
pub const WORKING_STALENESS_MS: i64 = 30_000;
/// Hard ceiling on how many live-candidate files discovery walks per provider when the
/// caller only asked for active sessions. Everything else is pruned by path before parsing.
pub const ACTIVE_SCAN_FILE_CAP: usize = 4_000;
pub const PROBE_WINDOW_BYTES: u64 = 64;
pub const MAX_TOOL_DETAIL_CHARS: usize = 4_000;
pub const MAX_TOOL_INPUT_PRE_PAIR_CHARS: usize = 1_800;
pub const MAX_TOOL_SUMMARY_CHARS: usize = 120;
pub const MAX_DIFF_LINES: usize = 40;
pub const MAX_TODOS: usize = 50;
pub const MAX_TODO_CONTENT_CHARS: usize = 200;
pub const MAX_QUESTIONS: usize = 4;
pub const MAX_OPTIONS_PER_QUESTION: usize = 4;
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;
pub const MAX_PREVIEW_CHARS: usize = 140;

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Semantic working indicator inferred strictly from transcript records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TailActivity {
    #[default]
    Unknown,
    Working,
    Idle,
    AwaitingUserInput,
}

#[derive(Debug, Clone, Default)]
pub struct HeaderMeta {
    pub session_id_hint: Option<String>,
    pub cwd: Option<String>,
    pub title_hint: Option<String>,
    pub model: Option<String>,
    pub effective_permission: Option<multibot_proto::PermissionLevel>,
    pub effort: Option<EffortLevel>,
}

/// First move of the turn recorded in a slice. The watcher uses it to tell a direct rewrite of a
/// Stop-hook-blocked draft from an agent that simply carried on working.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FirstTurnOutcome {
    /// Only metadata, thinking or Stop hook markers so far.
    #[default]
    None,
    /// A completed prose reply with no tool calls.
    FinalAssistantText,
    /// A user message, tool activity or a non-final assistant message.
    Other,
}

/// Complete output of parsing a byte slice `[slice_start..slice_end)` of a transcript.
#[derive(Debug, Clone, Default)]
pub struct ParsedSlice {
    pub messages: Vec<ChatMessage>,
    pub todos: Vec<TodoItem>,
    pub model: Option<String>,
    pub effective_permission: Option<multibot_proto::PermissionLevel>,
    pub effort: Option<EffortLevel>,
    pub context_tokens: Option<u64>,
    pub context_limit: Option<u64>,
    pub cwd: Option<String>,
    pub title_hint: Option<String>,
    pub session_id_hint: Option<String>,
    pub tail_activity: TailActivity,
    pub has_pending_question: bool,
    /// Provider records known to be commentary, streaming, or tool continuations.
    pub non_final_assistant_ids: HashSet<String>,
    pub last_assistant_id: Option<String>,
    pub last_assistant_preview: Option<String>,
    pub last_assistant_ms: Option<i64>,
    pub escalation: Option<EscalationSignal>,
    /// Message position of the last native wake that is not a visible user turn.
    pub last_background_trigger: Option<usize>,
    /// A Stop hook block in this slice was answered by a direct rewrite in this slice. A delta
    /// cannot retract the draft it already delivered, so the watcher must re-read the page instead.
    pub suppressed_stop_hook_draft: bool,
    /// The slice ends with a Stop hook block still waiting for the agent's next move.
    pub pending_stop_hook_block: bool,
    pub first_turn_outcome: FirstTurnOutcome,
    /// Messages before this index outlived an earlier Stop hook block and are never suppressed.
    stop_hook_draft_floor: usize,
}

/// Result returned by `read_history_page` for `ClientRequest::ReadHistory` & `WatchSession`.
#[derive(Debug, Clone)]
pub struct HistoryPage {
    pub messages: Vec<ChatMessage>,
    pub oldest_offset: u64,
    pub latest_offset: u64,
    pub has_more: bool,
    pub file_size: u64,
    pub file_mtime_ms: i64,
    pub probe_sha256: String,
    pub todos: Vec<TodoItem>,
    #[allow(dead_code)]
    pub tail_activity: TailActivity,
    #[allow(dead_code)]
    pub has_pending_question: bool,
    #[allow(dead_code)]
    pub model: Option<String>,
    pub pending_stop_hook_block: bool,
}

/// Result returned by `read_history_delta` for `watcher.rs` (`inotify` incremental appends).
#[derive(Debug, Clone)]
pub enum DeltaRead {
    /// No new complete newline-terminated bytes available yet.
    Unchanged {
        #[allow(dead_code)]
        offset: u64,
        #[allow(dead_code)]
        probe_sha256: String,
    },
    /// New complete lines parsed cleanly from `[prev_offset..latest_offset)`.
    Appended {
        messages: Vec<ChatMessage>,
        latest_offset: u64,
        probe_sha256: String,
        todos: Vec<TodoItem>,
        tail_activity: TailActivity,
        #[allow(dead_code)]
        has_pending_question: bool,
        pending_stop_hook_block: bool,
        first_turn_outcome: FirstTurnOutcome,
    },
    /// File shrunk, rotated, or boundary 64-byte probe mismatched; caller must re-sync.
    ResetRequired {
        #[allow(dead_code)]
        file_size: u64,
    },
}

pub struct DiscoveryContext<'a> {
    /// Sessions with a prompt in flight (`busy == true`).
    pub active_session_ids: &'a HashSet<String>,
    pub active_session_pids: &'a HashMap<String, u32>,
    /// Sessions this daemon holds open, busy or idle-connected. A chat that is open here is
    /// live even when nothing has written to its transcript for weeks.
    pub connected_session_ids: &'a HashSet<String>,
    pub metadata: &'a MetadataStore,
    pub archive: &'a ArchiveStore,
    /// Live chats and the legacy archive, read-only.
    pub live: &'a LiveActivity,
    /// When `false` (the default for `ListSessions`), archived and dead transcripts are
    /// never returned, so the desktop never streams 1,200 dead sessions.
    pub include_archived: bool,
    pub server_workspaces: &'a ServerWorkspaceIndex,
}

pub trait AgentProvider: Send + Sync {
    fn kind(&self) -> AgentKind;
    /// Newest-first transcript files under `home`, at most `limit`.
    ///
    /// `keep` runs before any file is parsed, so a provider can prune thousands of dead
    /// transcripts from directory metadata alone.
    fn discover_paths(
        &self,
        home: &Path,
        limit: usize,
        keep: &dyn Fn(&Path, i64) -> bool,
    ) -> Vec<(PathBuf, i64)>;
    fn parse_lines(&self, lines: &[LineSlice<'_>]) -> ParsedSlice;
    fn parse_slice(&self, bytes: &[u8], base_offset: u64) -> ParsedSlice {
        let lines = iter_complete_lines(bytes, base_offset);
        self.parse_lines(&lines)
    }
    fn extract_header_meta(&self, path: &Path) -> HeaderMeta;
}

// Normalize one record at a time, keeping both page memory and source byte ranges intact.
fn parse_normalized_messages(
    lines: &[LineSlice<'_>],
    prefix: &str,
    normalize: impl FnMut(Value) -> Option<Value>,
) -> ParsedSlice {
    let mut parsed = ClaudeProvider.parse_records(lines, normalize);
    let non_final_ids = std::mem::take(&mut parsed.non_final_assistant_ids);
    for message in &mut parsed.messages {
        let non_final = non_final_ids.contains(&message.id);
        if let Some(offset) = message.id.strip_prefix("claude-") {
            message.id = format!("{prefix}-{offset}");
        }
        if non_final {
            parsed.non_final_assistant_ids.insert(message.id.clone());
        }
    }
    populate_last_assistant_fields(&mut parsed);
    parsed
}

pub fn all_providers() -> Vec<Box<dyn AgentProvider>> {
    vec![
        Box::new(ClaudeProvider),
        Box::new(AntigravityProvider),
        Box::new(CodexProvider),
        Box::new(PiProvider),
        Box::new(CursorProvider),
    ]
}

pub fn provider_for(kind: AgentKind) -> Box<dyn AgentProvider> {
    match kind {
        AgentKind::Claude => Box::new(ClaudeProvider),
        AgentKind::Antigravity => Box::new(AntigravityProvider),
        AgentKind::Codex => Box::new(CodexProvider),
        AgentKind::Shell => Box::new(tmux::TmuxProvider),
        AgentKind::Pi => Box::new(PiProvider),
        AgentKind::Cursor => Box::new(CursorProvider),
    }
}

pub fn is_safe_transcript_path(path: &Path, root: &Path) -> bool {
    let Ok(canon_root) = fs::canonicalize(root) else {
        return false;
    };
    let Ok(canon_path) = fs::canonicalize(path) else {
        return false;
    };
    if !canon_path.is_file() {
        return false;
    }
    if canon_path.starts_with(&canon_root) {
        return true;
    }
    // Allow symlink living inside root pointing to regular file with matching filename.
    if fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
        && let Some(parent) = path.parent()
        && let Ok(canon_parent) = fs::canonicalize(parent)
        && canon_parent.starts_with(&canon_root)
        && path.file_name() == canon_path.file_name()
    {
        return true;
    }
    false
}

pub fn parse_iso_ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub fn system_time_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_ms() -> i64 {
    system_time_ms(SystemTime::now())
}

pub fn truncate_title(s: &str, max_chars: usize) -> String {
    let clean = collapse_whitespace(&strip_base64_cow(s));
    cap_chars(&clean, max_chars)
}

mod storage;
pub use storage::*;
mod discovery;
pub use discovery::*;
mod summary;
pub(crate) use summary::classify_user_turn;
pub use summary::*;
mod history;
pub use history::*;
mod history_io;
pub use history_io::*;
/// Native Codex thread names, read from `~/.codex/session_index.jsonl`.
mod codex_index;
pub(crate) use codex_index::codex_thread_names;
mod scrubber;
pub(crate) use scrubber::*;
mod messages;
pub use messages::*;
mod diff;
pub use diff::*;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
