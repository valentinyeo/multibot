use crate::settings::MultibotSettings;
pub use crate::smart_sections::{
    AllSidebarSmartSectionsConfig, IDLE_SESSION_CUTOFF_MS, SMART_SECTION_ACTIVE_ID,
    SMART_SECTION_IDLE_ID, SMART_SECTION_PROACTIVE_ID, SMART_SECTION_UNREAD_ID, SmartSection,
    is_smart_section_id,
};
use anyhow::{Context, Result};
use multibot_proto::{AgentKind, EscalationSignal, ProactiveConfig, SessionSummary, TurnOrigin};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STARRED_WORKSPACE_ID: &str = "__starred__";
pub const ALL_WORKSPACES_ID: &str = "__all__";
/// Order and visibility key for the `Frequent` view. It is never a stored workspace.
pub const FREQUENT_SPLIT_ID: &str = "__frequent__";
/// Order and visibility key for the `Proactive` view. It is never a stored workspace.
pub const PROACTIVE_WORKSPACE_ID: &str = "__proactive__";
pub const DEFAULT_WORKSPACE_ID: &str = "general";
pub const DEFAULT_WORKSPACE_NAME: &str = "General";
pub const RESERVED_OTHER_NAME: &str = "Other";
pub const MAX_SESSION_TITLE_CHARS: usize = 63;
pub const MAX_WORKSPACE_NAME_CHARS: usize = 63;
pub const MAX_WAITING_UNDO: usize = 32;
pub const MAX_PALETTE_RECENT_SESSIONS: usize = 5;
pub const PALETTE_MOST_USED_LIMIT: usize = 10;
pub const MAX_RECENT_VIEWS: usize = 64;

/// Half-life of one interaction's weight: every day older halves its pull on `Frequent`.
pub const FREQUENT_HALF_LIFE_MS: i64 = 24 * 60 * 60 * 1000;
/// A message you typed is worth four passive opens, because typing is deliberate work.
pub const FREQUENT_HUMAN_INPUT_WEIGHT: f64 = 4.0;
/// One settled open of a chat.
pub const FREQUENT_VISIT_WEIGHT: f64 = 1.0;
/// Visits inside the same minute collapse to one, so rapid double-clicks cannot inflate a score.
pub const FREQUENT_VISIT_BUCKET_MS: i64 = 60 * 1000;
/// A message today or yesterday from any device keeps a chat in `Frequent`.
pub const FREQUENT_INPUT_WINDOW_MS: i64 = 48 * 60 * 60 * 1000;
/// One settled open in the last half day is enough on its own.
pub const FREQUENT_VISIT_WINDOW_MS: i64 = 12 * 60 * 60 * 1000;
/// Distinct-bucket opens that mark a chat as a recurring daily-driver habit.
pub const FREQUENT_HABIT_MIN_VISITS: usize = 3;
pub const FREQUENT_DWELL_MS: i64 = 10 * 1000;
pub const FREQUENT_MAX_VISITS: usize = 128;
pub const SIDEBAR_FREQUENT_WINDOW_MS: i64 = 14 * 24 * 60 * 60 * 1000;
/// 2026-12-03T12:10Z, just after v0.1.512 shipped. Builds from v0.1.511 on clear a timed
/// workspace's chat reminders when it wakes, so only wake times before this can be leftovers.
pub const LEGACY_WORKSPACE_WAKE_CUTOFF_MS: i64 = 1_796_299_800_000;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn default_true() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_true(value: &bool) -> bool {
    *value
}

/// `Frequent`, `All`, `Favorites`, `Proactive` and `General`: views the user can reorder and
/// turn off, but never rename, archive, dissolve or delete.
pub fn is_system_workspace_id(id: &str) -> bool {
    matches!(
        id,
        FREQUENT_SPLIT_ID
            | ALL_WORKSPACES_ID
            | STARRED_WORKSPACE_ID
            | PROACTIVE_WORKSPACE_ID
            | DEFAULT_WORKSPACE_ID
    )
}

/// The sidebar scope an ordered entry opens: the system views are views over `All`.
pub fn order_entry_sidebar_target(id: &str) -> (&str, WorkspaceView) {
    match id {
        FREQUENT_SPLIT_ID => (ALL_WORKSPACES_ID, WorkspaceView::Frequent),
        ALL_WORKSPACES_ID => (ALL_WORKSPACES_ID, WorkspaceView::All),
        STARRED_WORKSPACE_ID => (ALL_WORKSPACES_ID, WorkspaceView::Favorites),
        PROACTIVE_WORKSPACE_ID => (ALL_WORKSPACES_ID, WorkspaceView::Proactive),
        id => (id, WorkspaceView::All),
    }
}

/// Current Unix wall-clock timestamp in milliseconds.
pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Atomically writes `value` as pretty JSON to `path` via a unique sibling `.tmp` file + rename.
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf);
    if let Some(ref dir) = parent {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("create parent dir {}", dir.display()))?;
    }

    let bytes = serde_json::to_vec_pretty(value).context("serialize json payload")?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let seq = TMP_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    let pid = std::process::id();
    let tmp_name = format!("{file_name}.{pid}.{seq}.tmp");
    let tmp_path: PathBuf = match &parent {
        Some(dir) => dir.join(&tmp_name),
        None => PathBuf::from(&tmp_name),
    };

    let write_res = (|| -> Result<()> {
        let mut file = std::fs::File::create(&tmp_path)
            .with_context(|| format!("create temp file {}", tmp_path.display()))?;
        file.write_all(&bytes)
            .with_context(|| format!("write temp file {}", tmp_path.display()))?;
        file.flush()
            .with_context(|| format!("flush temp file {}", tmp_path.display()))?;
        let _ = file.sync_all();
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = replace_file_atomic(&tmp_path, path, file_name, pid, seq) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

#[cfg(not(windows))]
fn replace_file_atomic(
    tmp_path: &Path,
    target_path: &Path,
    _file_name: &str,
    _pid: u32,
    _seq: u64,
) -> Result<()> {
    std::fs::rename(tmp_path, target_path)
        .with_context(|| format!("rename {} -> {}", tmp_path.display(), target_path.display()))
}

#[cfg(windows)]
fn replace_file_atomic(
    tmp_path: &Path,
    target_path: &Path,
    file_name: &str,
    pid: u32,
    seq: u64,
) -> Result<()> {
    if std::fs::rename(tmp_path, target_path).is_ok() {
        return Ok(());
    }
    if target_path.exists() {
        let bak_name = format!("{file_name}.{pid}.{seq}.bak");
        let bak_path = match target_path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.join(&bak_name),
            _ => PathBuf::from(&bak_name),
        };
        std::fs::rename(target_path, &bak_path).with_context(|| {
            format!(
                "move existing {} -> {}",
                target_path.display(),
                bak_path.display()
            )
        })?;
        match std::fs::rename(tmp_path, target_path) {
            Ok(()) => {
                let _ = std::fs::remove_file(&bak_path);
                return Ok(());
            }
            Err(err) => {
                let _ = std::fs::rename(&bak_path, target_path);
                return Err(err).with_context(|| {
                    format!(
                        "replace {} with {}",
                        target_path.display(),
                        tmp_path.display()
                    )
                });
            }
        }
    }
    std::fs::rename(tmp_path, target_path)
        .with_context(|| format!("rename {} -> {}", tmp_path.display(), target_path.display()))
}

// =============================================================================
// Canonical Session Keys & F2 Rename Helpers
// =============================================================================

pub fn agent_slug(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => "claude",
        AgentKind::Antigravity => "antigravity",
        AgentKind::Codex => "codex",
        AgentKind::Shell => "shell",
        AgentKind::Pi => "pi",
        AgentKind::Cursor => "cursor",
    }
}

pub fn canonical_session_key(host: &str, agent: AgentKind, session_id: &str) -> String {
    canonical_session_key_str(host, agent_slug(agent), session_id)
}

pub fn canonical_session_key_str(host: &str, agent: &str, session_id: &str) -> String {
    let trimmed_host = host.trim();
    let norm_host = if trimmed_host.is_empty() {
        "local".to_string()
    } else {
        trimmed_host.to_ascii_lowercase().replace(':', "_")
    };

    let trimmed_agent = agent.trim();
    let norm_agent = if trimmed_agent.is_empty() {
        "claude".to_string()
    } else {
        trimmed_agent.to_ascii_lowercase().replace(':', "_")
    };

    let norm_sid = session_id.trim();
    format!("{norm_host}:{norm_agent}:{norm_sid}")
}

/// The kind segment of a Room's sidebar key. No agent slug ever equals it, so a Room key
/// never collides with a bot session key.
const ROOM_KEY_KIND: &str = "room";

/// Sidebar key of a Room: `{host}:room:{room_id}`, normalized like every session key.
pub fn room_session_key(host: &str, room_id: &str) -> String {
    canonical_session_key_str(host, ROOM_KEY_KIND, room_id)
}

/// Returns the normalized `(host, room_id)` of a Room key, or `None` for any other key.
pub fn parse_room_session_key(key: &str) -> Option<(&str, &str)> {
    let (host, kind, room_id) = parse_session_key(key)?;
    (kind == ROOM_KEY_KIND).then_some((host, room_id))
}

pub fn is_room_session_key(key: &str) -> bool {
    parse_room_session_key(key).is_some()
}

pub fn parse_session_key(key: &str) -> Option<(&str, &str, &str)> {
    let mut parts = key.splitn(3, ':');
    let host = parts.next()?;
    let agent = parts.next()?;
    let sid = parts.next()?;
    if host.is_empty() || agent.is_empty() || sid.is_empty() {
        return None;
    }
    Some((host, agent, sid))
}

/// Unicode-scalar-safe truncation (never byte-slices inside a multi-byte UTF-8 character).
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Normalizes a workspace name that arrives from outside Multibot (the server-side
/// `multiprompt` state). Blank names are rejected so an import cannot create a nameless
/// workspace.
///
/// `Other` is deliberately allowed: the legacy app ships a workspace with that name, and the
/// ZigShell import already recreates it verbatim. `RESERVED_OTHER_NAME` only guards the
/// user-facing create and rename commands.
pub fn canonical_workspace_name(raw: &str) -> std::result::Result<String, WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WorkspaceError::EmptyName);
    }
    Ok(truncate_chars(trimmed, MAX_WORKSPACE_NAME_CHARS))
}

/// Canonical `F2` / `/rename` title normalization:
/// trims whitespace, ignores empty/blank input (`None`), caps at 63 Unicode chars.
pub fn canonicalize_session_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, MAX_SESSION_TITLE_CHARS))
}

// =============================================================================
// Core Data Types
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceView {
    #[default]
    All,
    Frequent,
    Favorites,
    Proactive,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceFolder {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub path: String,
}

pub fn normalize_folder_path(raw: &str) -> Option<String> {
    let mut path = String::new();
    for ch in raw.trim().chars() {
        let ch = if ch == '\\' { '/' } else { ch };
        if ch != '/' || !path.ends_with('/') {
            path.push(ch);
        }
    }
    if path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    (!path.is_empty()).then_some(path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceAssignmentSource {
    #[default]
    Manual,
    Folder,
    ServerHint,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Workspace {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<WorkspaceFolder>,
    #[serde(default, deserialize_with = "crate::favicons::deserialize_favicon")]
    pub favicon: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub snoozed: bool,
    #[serde(default)]
    pub snoozed_until_ms: Option<i64>,
    #[serde(default)]
    pub position: usize,
    #[serde(default)]
    pub last_active_session: Option<String>,
    #[serde(default)]
    pub own_browser_profile: bool,
    /// True once the user switches this workspace back to the shared profile, so the
    /// legacy `ZigShell` opt-in import never turns its dedicated profile on again.
    #[serde(default, skip_serializing_if = "is_false")]
    pub own_browser_profile_overridden: bool,
}

impl Workspace {
    /// True when [`WorkspaceStore::rename_workspace`] can rename this workspace.
    /// Starred is a view rather than a stored workspace, `General` is the catch-all
    /// bucket, and "Other" is reserved.
    pub fn is_renamable(&self) -> bool {
        !self.archived
            && self.id != STARRED_WORKSPACE_ID
            && self.id != DEFAULT_WORKSPACE_ID
            && !self.name.trim().eq_ignore_ascii_case(RESERVED_OTHER_NAME)
    }

    /// Returns true if the workspace is snoozed at `now_ms`.
    /// Expiry boundary is inclusive: at `now_ms == snoozed_until_ms` the workspace is awake.
    pub fn is_snoozed_at(&self, now_ms: i64) -> bool {
        match self.snoozed_until_ms {
            Some(until) => now_ms < until,
            None => self.snoozed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub collapsed: bool,
    /// Workspace ID or `STARRED_WORKSPACE_ID` for Starred-scoped groups.
    pub workspace_id: String,
    #[serde(default)]
    pub position: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    #[serde(default, deserialize_with = "crate::favicons::deserialize_favicon")]
    pub favicon: Option<String>,
    #[serde(default)]
    pub full_width: bool,
    #[serde(default)]
    pub hibernate_wake_on_reply: bool,
    #[serde(default)]
    pub hibernate_reply_boundary: Option<WaitingEntry>,
    /// Hibernated with no wake time: stays hidden until the user wakes it (or a reply
    /// wakes it when `hibernate_wake_on_reply` is set).
    #[serde(default)]
    pub hibernated_indefinitely: bool,
    #[serde(default)]
    pub dissolved_at_ms: Option<i64>,
    #[serde(default)]
    pub face: Option<u8>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub remind_at_ms: Option<i64>,
    #[serde(default)]
    pub reminder_note: Option<String>,
    /// When a timed hibernation last woke this chat; it sorts like activity at that moment.
    #[serde(default)]
    pub woke_at_ms: Option<i64>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_source: WorkspaceAssignmentSource,
    /// When `(workspace_id, workspace_source, group_id)` last changed, on the wire and in the
    /// sync journal only. `None` in a snapshot means "same as the entity's `updated_at_ms`".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_updated_at_ms: Option<i64>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub starred_pinned: bool,
    // Local pin choices must survive repeated legacy imports and live-key reconciliation.
    #[serde(default)]
    pub pin_overridden: bool,
    #[serde(default)]
    pub starred_pin_overridden: bool,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub starred_group_id: Option<String>,
    #[serde(default)]
    pub manual_order: Option<usize>,
    #[serde(default)]
    pub starred_manual_order: Option<usize>,
    /// Pinned on top of `All`. Device-local: the account sync schema does not accept it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub all_pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_manual_order: Option<usize>,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub last_used_ms: i64,
    #[serde(default)]
    pub last_input_ms: Option<i64>,
    #[serde(default)]
    pub frequent_visits_ms: Vec<i64>,
}

impl Default for SessionMeta {
    fn default() -> Self {
        Self {
            favicon: None,
            full_width: false,
            hibernate_wake_on_reply: false,
            hibernate_reply_boundary: None,
            hibernated_indefinitely: false,
            dissolved_at_ms: None,
            face: None,
            color: None,
            remind_at_ms: None,
            reminder_note: None,
            woke_at_ms: None,
            workspace_id: None,
            workspace_source: WorkspaceAssignmentSource::Manual,
            workspace_updated_at_ms: None,
            pinned: false,
            starred_pinned: false,
            pin_overridden: false,
            starred_pin_overridden: false,
            group_id: None,
            starred_group_id: None,
            manual_order: None,
            starred_manual_order: None,
            all_pinned: false,
            all_manual_order: None,
            muted: false,
            last_used_ms: 0,
            last_input_ms: None,
            frequent_visits_ms: Vec::new(),
        }
    }
}

/// The list a pin belongs to. A chat is pinned separately in each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinScope {
    Workspace,
    Starred,
    All,
}

impl PinScope {
    pub fn for_workspace_id(workspace_id: &str) -> Self {
        match workspace_id {
            STARRED_WORKSPACE_ID => Self::Starred,
            ALL_WORKSPACES_ID => Self::All,
            _ => Self::Workspace,
        }
    }
}

impl SessionMeta {
    fn is_pinned_in(&self, scope: PinScope) -> bool {
        match scope {
            PinScope::Workspace => self.pinned,
            PinScope::Starred => self.starred_pinned,
            PinScope::All => self.all_pinned,
        }
    }

    fn manual_order_in(&self, scope: PinScope) -> Option<usize> {
        match scope {
            PinScope::Workspace => self.manual_order,
            PinScope::Starred => self.starred_manual_order,
            PinScope::All => self.all_manual_order,
        }
    }

    fn set_manual_order_in(&mut self, scope: PinScope, order: usize) {
        match scope {
            PinScope::Workspace => self.manual_order = Some(order),
            PinScope::Starred => self.starred_manual_order = Some(order),
            PinScope::All => self.all_manual_order = Some(order),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SessionLifecycle {
    #[default]
    Active,
    Done,
    Hibernated,
    Dissolved,
}

impl SessionLifecycle {
    pub const ALL: [Self; 4] = [Self::Active, Self::Done, Self::Hibernated, Self::Dissolved];

    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "Inbox",
            Self::Done => "Done",
            Self::Hibernated => "Hibernated",
            Self::Dissolved => "Dissolved",
        }
    }

    pub fn go_key(key: &str) -> Option<Self> {
        match key {
            "i" => Some(Self::Active),
            "e" => Some(Self::Done),
            "h" => Some(Self::Hibernated),
            "d" => Some(Self::Dissolved),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTitleOverride {
    pub title: String,
    #[serde(default = "default_true")]
    pub manual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnreadBoundary {
    #[serde(default)]
    pub last_read_assistant_id: Option<String>,
    #[serde(default)]
    pub last_read_ms: i64,
    #[serde(default)]
    pub manual_unread: Option<bool>,
}

impl UnreadBoundary {
    /// Written by [`WorkspaceStore::seed_unseen_session_read_if_missing`], not by a visit:
    /// every real read or unread mark sets `manual_unread`.
    pub(crate) fn is_seed(&self) -> bool {
        self.manual_unread.is_none() && self.last_read_ms > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitingEntry {
    pub archived_at_ms: i64,
    #[serde(default)]
    pub last_activity_ms: i64,
    #[serde(default)]
    pub last_assistant_id: Option<String>,
    #[serde(default)]
    pub was_unread: bool,
    /// The chat did not need attention when it was marked Done, so a later
    /// `needs_attention` flip wakes it even without a new assistant message.
    #[serde(default)]
    pub quiet_at_archive: bool,
    /// An approval prompt was already pending at Done time; only a new one wakes the chat.
    #[serde(default)]
    pub approval_at_archive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingUndoItem {
    pub session_key: String,
    pub entry: WaitingEntry,
    /// Read boundary before Done stamped a new one, restored by undo.
    #[serde(default)]
    pub previous_boundary: Option<UnreadBoundary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentViewEntry {
    pub session_key: String,
    pub viewed_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxSplitSettings {
    #[serde(default = "default_true")]
    pub frequent: bool,
    #[serde(default = "default_true")]
    pub favorites: bool,
    #[serde(default = "default_true")]
    pub all: bool,
    #[serde(default = "default_true")]
    pub frequent_first: bool,
    /// Omitted while on, so a sync server that predates it still accepts the snapshot.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub general: bool,
    /// Omitted while on, for the same reason as `general`.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub proactive: bool,
    /// The user's unified order of system views and workspace ids. Empty means the
    /// default order; see [`WorkspaceStore::ordered_workspace_entries`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub split_order: Vec<String>,
}

impl Default for InboxSplitSettings {
    fn default() -> Self {
        Self {
            frequent: true,
            favorites: true,
            all: true,
            frequent_first: true,
            general: true,
            proactive: true,
            split_order: Vec::new(),
        }
    }
}

/// One entry of the unified order shared by the Inbox split bar, the Sidebar workspace
/// switcher and Settings -> Workspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedWorkspaceEntry {
    pub id: String,
    pub name: String,
    /// `Frequent`, `All`, `Favorites`, `Proactive` or `General`.
    pub system: bool,
    /// System views can be turned off; workspaces are always on.
    pub enabled: bool,
}

impl OrderedWorkspaceEntry {
    pub fn inbox_split(&self) -> InboxSplit {
        match self.id.as_str() {
            FREQUENT_SPLIT_ID => InboxSplit::Frequent,
            ALL_WORKSPACES_ID => InboxSplit::All,
            STARRED_WORKSPACE_ID => InboxSplit::Favorites,
            PROACTIVE_WORKSPACE_ID => InboxSplit::Proactive,
            id => InboxSplit::Workspace(id.to_string()),
        }
    }

    pub fn sidebar_target(&self) -> (&str, WorkspaceView) {
        order_entry_sidebar_target(&self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredReaction {
    pub message_id: String,
    pub emoji: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceStore {
    #[serde(default)]
    pub workspaces: Vec<Workspace>,
    #[serde(default)]
    pub favorites: HashSet<String>,
    #[serde(default)]
    pub groups: Vec<SessionGroup>,
    #[serde(default)]
    pub session_meta: HashMap<String, SessionMeta>,
    #[serde(default = "default_true")]
    pub auto_sort: bool,
    #[serde(default)]
    pub pinned_section_collapsed: bool,
    #[serde(default)]
    pub recents_section_collapsed: bool,
    #[serde(default)]
    pub rooms_section_collapsed: bool,
    /// Smart sections the user collapsed or expanded, by section ID. This device only.
    #[serde(default)]
    pub smart_section_collapsed: HashMap<String, bool>,
    #[serde(default)]
    pub session_titles: HashMap<String, SessionTitleOverride>,
    #[serde(default)]
    pub unread_boundaries: HashMap<String, UnreadBoundary>,
    /// Hosts whose first session list was already seeded. Saved, so a relaunch does not mark
    /// chats read that arrived since.
    #[serde(default)]
    pub unread_seeded_hosts: HashSet<String>,
    #[serde(default)]
    pub waiting_sessions: HashMap<String, WaitingEntry>,
    #[serde(default)]
    pub waiting_undo_stack: Vec<WaitingUndoItem>,
    #[serde(default)]
    pub inbox_excluded: HashSet<String>,
    #[serde(default)]
    pub recent_views: Vec<RecentViewEntry>,
    #[serde(default)]
    pub inbox_settings: InboxSplitSettings,
    #[serde(default)]
    pub reactions: HashMap<String, Vec<StoredReaction>>,
}

impl Default for WorkspaceStore {
    fn default() -> Self {
        Self {
            workspaces: Vec::new(),
            favorites: HashSet::new(),
            groups: Vec::new(),
            session_meta: HashMap::new(),
            auto_sort: true,
            pinned_section_collapsed: false,
            recents_section_collapsed: false,
            rooms_section_collapsed: false,
            smart_section_collapsed: HashMap::new(),
            session_titles: HashMap::new(),
            unread_boundaries: HashMap::new(),
            unread_seeded_hosts: HashSet::new(),
            waiting_sessions: HashMap::new(),
            waiting_undo_stack: Vec::new(),
            inbox_excluded: HashSet::new(),
            recent_views: Vec::new(),
            inbox_settings: InboxSplitSettings::default(),
            reactions: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceError {
    EmptyName,
    ReservedName,
    NotFound(String),
    CannotDeleteStarred,
    NonEmptyRequiresTarget { session_count: usize },
    InvalidMoveTarget(String),
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => write!(f, "workspace name cannot be empty"),
            Self::ReservedName => write!(f, "\"Other\" is a reserved workspace name"),
            Self::NotFound(id) => write!(f, "workspace not found: {id}"),
            Self::CannotDeleteStarred => write!(f, "cannot delete the Starred workspace"),
            Self::NonEmptyRequiresTarget { session_count } => write!(
                f,
                "workspace still contains {session_count} session(s); choose a target workspace"
            ),
            Self::InvalidMoveTarget(id) => write!(f, "invalid target workspace: {id}"),
        }
    }
}

impl std::error::Error for WorkspaceError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteWorkspaceOutcome {
    pub deleted_id: String,
    pub moved_sessions: usize,
    pub moved_to: Option<String>,
    pub created_default_general: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderDirection {
    Up,
    Down,
}

/// Lightweight view passed into Sidebar, Inbox, and Palette engines.
#[derive(Debug, Clone)]
pub struct SessionInput<'a> {
    pub key: String,
    pub host: &'a str,
    pub summary: &'a SessionSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarRow {
    pub session_key: String,
    pub session_id: String,
    pub host: String,
    pub agent: AgentKind,
    pub title: String,
    pub cwd: Option<String>,
    pub workspace_id: String,
    pub workspace_name: String,
    pub pinned: bool,
    pub favorite: bool,
    pub unread: bool,
    pub working: bool,
    pub muted: bool,
    /// Read, quiet and untouched for [`IDLE_SESSION_CUTOFF_MS`].
    pub idle_sleeping: bool,
    pub used_ms: i64,
    pub group_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarGroupView {
    pub group: SessionGroup,
    pub items: Vec<SidebarRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SidebarLayout {
    pub pinned_tiles: Vec<SidebarRow>,
    pub groups: Vec<SidebarGroupView>,
    pub recents: Vec<SidebarRow>,
    /// Exact block layout order: group members (by group position), ungrouped pinned, ungrouped recents.
    pub flat_display_order: Vec<String>,
    /// `Ctrl+1..9` jump order: pinned tiles FIRST, then non-collapsed group members, then recents.
    pub ctrl_digit_order: Vec<String>,
    /// `false` when the scope renders as one flat list; recents then never collapse.
    pub has_recents_header: bool,
}

impl SidebarLayout {
    pub fn resolve_ctrl_digit(&self, digit: u8) -> Option<&str> {
        if !(1..=9).contains(&digit) {
            return None;
        }
        self.ctrl_digit_order
            .get((digit - 1) as usize)
            .map(String::as_str)
    }

    pub fn total_visible_sessions(&self) -> usize {
        self.pinned_tiles.len()
            + self.groups.iter().map(|g| g.items.len()).sum::<usize>()
            + self.recents.len()
    }
}

// =============================================================================
// Inbox & Frequent Types
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxSplit {
    Frequent,
    #[default]
    All,
    Favorites,
    Proactive,
    Workspace(String),
}

pub fn session_needs_you(summary: &SessionSummary, unread: bool) -> bool {
    summary.blocked_reason.is_some()
        || summary.waiting_for_permission
        || summary.escalation == Some(EscalationSignal::Notify)
        || summary.needs_attention
        || (unread
            && summary.last_turn_origin == TurnOrigin::Human
            && summary.escalation != Some(EscalationSignal::Silent))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRow {
    pub reminder_note: Option<String>,
    pub session_key: String,
    pub session_id: String,
    pub host: String,
    pub agent: AgentKind,
    pub title: String,
    pub cwd: Option<String>,
    pub preview: Option<String>,
    pub workspace_id: String,
    pub workspace_name: String,
    pub workspace_position: usize,
    pub needs_you: bool,
    pub unread: bool,
    pub working: bool,
    /// Live subworkers the agent started; the Inbox shows the bare count.
    pub subworker_count: usize,
    /// The schedule while proactive mode is on; the Inbox shows a bare clock.
    pub proactive: Option<ProactiveConfig>,
    pub waiting_for_permission: bool,
    pub favorite: bool,
    pub last_activity_ms: i64,
    pub last_visit_ms: i64,
    pub sort_ms: i64,
    pub frequent_key_ms: i64,
    /// Time-decayed frecency used to rank the Inbox `Frequent` split.
    pub frequent_score: u64,
}

/// Tracks focused user-selected dwell periods so visits are recorded once after `>= 10s`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrontPeriodTracker {
    active_session_key: Option<String>,
    start_ms: i64,
    start_tick_ms: u64,
    recorded: bool,
}

impl FrontPeriodTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the current focused selection. Losing focus or non-user-initiated selection
    /// cancels the pending dwell timer so focus loss resets the 10s clock.
    pub fn select(
        &mut self,
        session_key: Option<&str>,
        user_initiated: bool,
        focused: bool,
        now_ms: i64,
        tick_ms: u64,
    ) -> bool {
        if !user_initiated || !focused {
            self.reset();
            return false;
        }
        let Some(key) = session_key.filter(|k| !k.is_empty()) else {
            self.reset();
            return false;
        };
        if self.active_session_key.as_deref() == Some(key) {
            return true;
        }
        self.active_session_key = Some(key.to_string());
        self.start_ms = now_ms;
        self.start_tick_ms = tick_ms;
        self.recorded = false;
        true
    }

    pub fn reset(&mut self) {
        self.active_session_key = None;
        self.start_ms = 0;
        self.start_tick_ms = 0;
        self.recorded = false;
    }

    /// Emits `Some((session_key, start_ms))` at most once when dwell reaches `FREQUENT_DWELL_MS`.
    pub fn poll_visit(&mut self, tick_ms: u64) -> Option<(String, i64)> {
        if self.recorded {
            return None;
        }
        let key = self.active_session_key.as_ref()?;
        if tick_ms >= self.start_tick_ms
            && tick_ms.saturating_sub(self.start_tick_ms) >= FREQUENT_DWELL_MS as u64
        {
            self.recorded = true;
            return Some((key.clone(), self.start_ms));
        }
        None
    }
}

/// Inclusive 48h input recency check (`stamp >= now_ms - 48h`).
pub fn is_frequent_input_recent(effective_input_ms: Option<i64>, now_ms: i64) -> bool {
    let cutoff = now_ms.saturating_sub(FREQUENT_INPUT_WINDOW_MS);
    effective_input_ms.is_some_and(|t| t >= cutoff)
}

/// The newest real human message anywhere: this device's stored input and the daemon's
/// server-authoritative `last_human_input_ms`, whichever is newer.
pub fn effective_human_input_ms(
    meta_last_input_ms: Option<i64>,
    summary_last_human_input_ms: Option<i64>,
) -> Option<i64> {
    [meta_last_input_ms, summary_last_human_input_ms]
        .into_iter()
        .flatten()
        .max()
}

/// Weight of one interaction `ts_ms` when scored at `now_ms`. Clock skew clamps to fresh,
/// and anything older than the rolling window weighs nothing.
pub fn frequent_decay_weight(ts_ms: i64, now_ms: i64) -> f64 {
    if ts_ms < now_ms.saturating_sub(SIDEBAR_FREQUENT_WINDOW_MS) {
        return 0.0;
    }
    let age_ms = now_ms.saturating_sub(ts_ms).max(0);
    0.5_f64.powf(age_ms as f64 / FREQUENT_HALF_LIFE_MS as f64)
}

/// Exponentially time-decayed frecency, as a deterministic fixed-point integer so ordering
/// stays total and no `NaN` can reach a comparator.
///
/// Real human messages and settled opens both decay with a 24h half-life inside the rolling
/// 14-day window. Visits are collapsed per [`FREQUENT_VISIT_BUCKET_MS`] so ten clicks inside
/// ten seconds count once, while three opens an hour apart count three times.
pub fn frequent_score(visits: &[i64], effective_input_ms: Option<i64>, now_ms: i64) -> u64 {
    let cutoff = now_ms.saturating_sub(SIDEBAR_FREQUENT_WINDOW_MS);
    let mut raw = 0.0;
    // Sorting keeps the floating-point sum in one fixed order, so two devices holding the
    // same visits always agree on the score.
    let mut in_window: Vec<i64> = visits.iter().copied().filter(|&v| v >= cutoff).collect();
    in_window.sort_unstable();
    let mut seen_buckets: HashSet<i64> = HashSet::new();
    for visit in in_window.iter().rev() {
        // Newest visit per bucket wins, so an accidental double-click adds nothing.
        if !seen_buckets.insert(visit.div_euclid(FREQUENT_VISIT_BUCKET_MS)) {
            continue;
        }
        raw += FREQUENT_VISIT_WEIGHT * frequent_decay_weight(*visit, now_ms);
    }
    if let Some(input_ms) = effective_input_ms.filter(|&t| t >= cutoff) {
        raw += FREQUENT_HUMAN_INPUT_WEIGHT * frequent_decay_weight(input_ms, now_ms);
    }
    (raw * 1000.0).round() as u64
}

/// Qualifies for the Inbox `Frequent` split when the user typed in the last 48h, opened the
/// chat in the last 12h, or opened it on three separate minutes inside the rolling window.
/// A chat driven only by cron, meetings, bot replies or cross-session prompts qualifies never.
pub fn qualifies_for_frequent(
    visits: &[i64],
    effective_input_ms: Option<i64>,
    now_ms: i64,
) -> bool {
    if is_frequent_input_recent(effective_input_ms, now_ms) {
        return true;
    }
    let visit_cutoff = now_ms.saturating_sub(FREQUENT_VISIT_WINDOW_MS);
    if visits.iter().any(|&v| v >= visit_cutoff) {
        return true;
    }
    let habit_cutoff = now_ms.saturating_sub(SIDEBAR_FREQUENT_WINDOW_MS);
    let habit_buckets: HashSet<i64> = visits
        .iter()
        .filter(|&&v| v >= habit_cutoff)
        .map(|&v| v.div_euclid(FREQUENT_VISIT_BUCKET_MS))
        .collect();
    habit_buckets.len() >= FREQUENT_HABIT_MIN_VISITS
}

/// Recency key for `Frequent`: the user's latest interaction, typed or opened.
pub fn frequent_order_key(visits: &[i64], effective_input_ms: Option<i64>) -> i64 {
    let visit_ms = visits.iter().copied().max().unwrap_or(0);
    effective_input_ms.unwrap_or(0).max(visit_ms)
}

// =============================================================================
// WorkspaceStore Implementation
// =============================================================================

/// The reply snapshot a hibernated session compares new replies against for Wake on reply.
fn hibernate_boundary(summary: &SessionSummary) -> WaitingEntry {
    WaitingEntry {
        archived_at_ms: now_unix_ms(),
        last_activity_ms: summary.last_assistant_ms.unwrap_or(summary.updated_at_ms),
        last_assistant_id: summary.last_assistant_id.clone(),
        was_unread: summary.needs_attention,
        quiet_at_archive: false,
        approval_at_archive: summary.waiting_for_permission,
    }
}

impl WorkspaceStore {
    pub fn is_smart_filter_scope(workspace_id: &str, view: WorkspaceView) -> bool {
        workspace_id == ALL_WORKSPACES_ID
            || workspace_id == STARRED_WORKSPACE_ID
            || view != WorkspaceView::All
    }

    /// True for a stored workspace, including imported ones. `All`, `Starred` and the `General`
    /// catch-all bucket are never real workspaces.
    pub fn is_real_workspace_id(&self, workspace_id: &str) -> bool {
        workspace_id != ALL_WORKSPACES_ID
            && workspace_id != STARRED_WORKSPACE_ID
            && workspace_id != DEFAULT_WORKSPACE_ID
            && self.workspace_by_id(workspace_id).is_some()
    }

    pub fn real_workspaces(&self) -> Vec<&Workspace> {
        self.workspaces
            .iter()
            .filter(|w| {
                !w.archived
                    && w.id != ALL_WORKSPACES_ID
                    && w.id != STARRED_WORKSPACE_ID
                    && w.id != DEFAULT_WORKSPACE_ID
            })
            .collect()
    }

    pub fn add_workspace_folder(
        &mut self,
        workspace_id: &str,
        host: Option<String>,
        path: &str,
    ) -> Result<bool> {
        anyhow::ensure!(
            self.is_real_workspace_id(workspace_id),
            "Choose a real workspace"
        );
        let path = normalize_folder_path(path).context("Folder path is empty")?;
        let host = host.map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
        let folder = WorkspaceFolder { host, path };
        let workspace = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .unwrap();
        if workspace.folders.contains(&folder) {
            return Ok(false);
        }
        workspace.folders.push(folder);
        Ok(true)
    }

    pub fn remove_workspace_folder(
        &mut self,
        workspace_id: &str,
        host: Option<&str>,
        path: &str,
    ) -> bool {
        if !self.is_real_workspace_id(workspace_id) {
            return false;
        }
        let Some(path) = normalize_folder_path(path) else {
            return false;
        };
        let host = host.map(str::trim).filter(|h| !h.is_empty());
        let workspace = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .unwrap();
        let before = workspace.folders.len();
        workspace
            .folders
            .retain(|f| f.path != path || f.host.as_deref() != host);
        before != workspace.folders.len()
    }

    pub fn match_folder_workspace(&self, host: &str, cwd: &str) -> Option<String> {
        let cwd = normalize_folder_path(cwd)?;
        self.real_workspaces()
            .into_iter()
            .flat_map(|w| w.folders.iter().map(move |f| (w, f)))
            .filter(|(_, f)| {
                (f.host.is_none() || f.host.as_deref() == Some(host))
                    && (cwd == f.path || f.path == "/" || cwd.starts_with(&format!("{}/", f.path)))
            })
            .max_by_key(|(w, f)| {
                (
                    f.path.len(),
                    f.host.is_some(),
                    std::cmp::Reverse(w.position),
                )
            })
            .map(|(w, _)| w.id.clone())
    }

    pub fn reapply_folder_routing<'a, I>(&mut self, sessions: I) -> usize
    where
        I: IntoIterator<Item = (&'a str, &'a SessionSummary)>,
    {
        sessions
            .into_iter()
            .map(|(host, summary)| self.reconcile_session(host, summary))
            .sum()
    }

    pub fn set_workspace_favicon(&mut self, workspace_id: &str, filename: Option<String>) -> bool {
        // `General` is the catch-all bucket: it may never own a workspace favicon, but
        // clearing a legacy one stays allowed so an old file can be removed cleanly.
        let is_general = workspace_id == DEFAULT_WORKSPACE_ID;
        if filename.is_some() {
            if !self.is_real_workspace_id(workspace_id) {
                return false;
            }
        } else if !is_general && !self.is_real_workspace_id(workspace_id) {
            return false;
        }
        let Some(workspace) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) else {
            return false;
        };
        workspace.favicon = filename.filter(|name| crate::favicons::valid_favicon_basename(name));
        true
    }

    pub fn set_session_favicon(&mut self, session_key: &str, filename: Option<String>) {
        self.session_meta
            .entry(session_key.into())
            .or_default()
            .favicon = filename.filter(|name| crate::favicons::valid_favicon_basename(name));
    }

    pub fn resolve_session_favicon(&self, session_key: &str) -> Option<&str> {
        if let Some(favicon) = self
            .session_meta
            .get(session_key)
            .and_then(|m| m.favicon.as_deref())
        {
            return Some(favicon);
        }
        // Rooms keep their group icon unless given one of their own.
        if is_room_session_key(session_key) {
            return None;
        }
        // Unassigned sessions in `General` never inherit a workspace favicon.
        let workspace_id = self.effective_workspace_id(session_key);
        if workspace_id == DEFAULT_WORKSPACE_ID {
            return None;
        }
        self.workspace_by_id(&workspace_id)
            .and_then(|w| w.favicon.as_deref())
    }

    pub fn replace_session_key(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        if let Some(value) = self.session_meta.remove(old) {
            self.session_meta.insert(new.into(), value);
        }
        if let Some(value) = self.session_titles.remove(old) {
            self.session_titles.insert(new.into(), value);
        }
        if let Some(value) = self.unread_boundaries.remove(old) {
            self.unread_boundaries.insert(new.into(), value);
        }
        if let Some(value) = self.waiting_sessions.remove(old) {
            self.waiting_sessions.insert(new.into(), value);
        }
        if let Some(value) = self.reactions.remove(old) {
            self.reactions.insert(new.into(), value);
        }
        if self.favorites.remove(old) {
            self.favorites.insert(new.into());
        }
        if self.inbox_excluded.remove(old) {
            self.inbox_excluded.insert(new.into());
        }
        for entry in &mut self.recent_views {
            if entry.session_key == old {
                entry.session_key = new.into();
            }
        }
        for entry in &mut self.waiting_undo_stack {
            if entry.session_key == old {
                entry.session_key = new.into();
            }
        }
    }

    pub fn new() -> Self {
        let mut store = Self::default();
        store.ensure_default_workspace();
        store
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read workspaces file {}", path.display()))?;
        let mut parsed: Self = serde_json::from_str(&text)
            .with_context(|| format!("parse workspaces json {}", path.display()))?;
        if parsed.workspaces.len() > 1 && parsed.workspaces.iter().all(|w| w.position == 0) {
            parsed.normalize_workspace_positions();
        }
        if !parsed
            .workspaces
            .iter()
            .any(|w| !w.archived && w.snoozed_until_ms.is_some())
        {
            parsed.ensure_default_workspace();
        }
        parsed.sanitize_general_workspace();
        parsed.repair_cross_workspace_groups();
        Ok(parsed)
    }

    /// Repairs chats whose section belongs to a different workspace than the chat itself.
    ///
    /// Moving a chat always clears its section, so `General` plus a section of a real workspace
    /// is a synced overwrite: the section still names the right workspace, and the chat returns
    /// there. Between two real workspaces the chat's workspace wins and the section is dropped.
    pub fn repair_cross_workspace_groups(&mut self) -> bool {
        let group_workspaces: HashMap<&str, &str> = self
            .groups
            .iter()
            .filter(|group| {
                group.workspace_id != STARRED_WORKSPACE_ID
                    && self
                        .workspaces
                        .iter()
                        .any(|w| w.id == group.workspace_id && !w.archived)
            })
            .map(|group| (group.id.as_str(), group.workspace_id.as_str()))
            .collect();
        let mut changed = false;
        for meta in self.session_meta.values_mut() {
            let Some(&group_workspace) = meta
                .group_id
                .as_deref()
                .and_then(|group_id| group_workspaces.get(group_id))
            else {
                continue;
            };
            // An unassigned chat, or one whose workspace is gone, is shown in `General`, so a
            // `General` section is valid for it.
            let workspace = meta.workspace_id.as_deref().unwrap_or(DEFAULT_WORKSPACE_ID);
            if workspace == group_workspace
                || (group_workspace == DEFAULT_WORKSPACE_ID
                    && !self.workspaces.iter().any(|w| w.id == workspace))
            {
                continue;
            }
            if workspace == DEFAULT_WORKSPACE_ID {
                meta.workspace_id = Some(group_workspace.to_string());
            } else {
                meta.group_id = None;
            }
            changed = true;
        }
        changed
    }

    /// `General` is the unassigned catch-all bucket, so a favicon or folder rule
    /// saved on it by an older build is dropped on load.
    pub fn sanitize_general_workspace(&mut self) -> bool {
        let Some(general) = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == DEFAULT_WORKSPACE_ID)
        else {
            return false;
        };
        let mut changed = false;
        if general.favicon.is_some() {
            general.favicon = None;
            changed = true;
        }
        if !general.folders.is_empty() {
            general.folders.clear();
            changed = true;
        }
        changed
    }

    pub fn load_or_default(path: &Path) -> Self {
        Self::load_from(path).unwrap_or_else(|_| Self::new())
    }

    pub fn load() -> Self {
        Self::load_or_default(&MultibotSettings::workspaces_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        atomic_write_json(path, self)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&MultibotSettings::workspaces_path())
    }

    pub fn set_reminder(&mut self, key: &str, remind_at_ms: Option<i64>, note: Option<&str>) {
        let meta = self.session_meta.entry(key.to_string()).or_default();
        meta.remind_at_ms = remind_at_ms;
        if remind_at_ms.is_none() {
            meta.hibernate_reply_boundary = None;
        }
        meta.reminder_note = remind_at_ms.and_then(|_| {
            note.map(str::trim)
                .filter(|n| !n.is_empty())
                .map(|n| n.chars().take(200).collect())
        });
    }

    /// Workspace name of `key` when it may appear under Ctrl+K `Recent sessions`:
    /// active, not waiting, and in a workspace that is neither archived nor snoozed.
    pub fn recent_session_workspace_name(
        &self,
        key: &str,
        summary: &SessionSummary,
        now_ms: i64,
    ) -> Option<String> {
        if self.waiting_sessions.contains_key(key)
            || summary.archived
            || self.session_lifecycle(key, summary, now_ms) != SessionLifecycle::Active
        {
            return None;
        }
        let ws_id = self.effective_workspace_id(key);
        match self.workspace_by_id(&ws_id) {
            Some(ws) if ws.archived || ws.is_snoozed_at(now_ms) => None,
            Some(ws) => Some(ws.name.clone()),
            None => Some(DEFAULT_WORKSPACE_NAME.to_string()),
        }
    }

    pub fn session_lifecycle(
        &self,
        key: &str,
        summary: &SessionSummary,
        now_ms: i64,
    ) -> SessionLifecycle {
        let meta = self.session_meta.get(key);
        if (summary.archived && summary.archive_kill_process)
            || meta.is_some_and(|m| m.dissolved_at_ms.is_some())
        {
            SessionLifecycle::Dissolved
        } else if meta.is_some_and(|m| {
            m.hibernated_indefinitely || m.remind_at_ms.is_some_and(|at| at > now_ms)
        }) {
            SessionLifecycle::Hibernated
        } else if !self.reminder_due(key, now_ms)
            && (summary.archived || self.waiting_sessions.contains_key(key))
        {
            SessionLifecycle::Done
        } else {
            SessionLifecycle::Active
        }
    }

    pub fn move_to_inbox(&mut self, key: &str) {
        self.waiting_sessions.remove(key);
        self.set_reminder(key, None, None);
        if let Some(meta) = self.session_meta.get_mut(key) {
            meta.dissolved_at_ms = None;
            meta.hibernated_indefinitely = false;
            meta.hibernate_wake_on_reply = false;
        }
    }

    pub fn hibernate_session(
        &mut self,
        key: &str,
        summary: &SessionSummary,
        until: Option<i64>,
        note: Option<&str>,
        wake_on_reply: bool,
    ) {
        self.move_to_inbox(key);
        self.set_reminder(key, until, note);
        let meta = self.session_meta.get_mut(key).unwrap();
        meta.hibernate_wake_on_reply = wake_on_reply;
        meta.hibernate_reply_boundary = until.map(|_| hibernate_boundary(summary));
    }

    /// Hibernates a session with no wake time. It stays hidden until the user wakes it,
    /// or until a reply arrives when `wake_on_reply` is set.
    pub fn hibernate_session_indefinite(
        &mut self,
        key: &str,
        summary: &SessionSummary,
        wake_on_reply: bool,
    ) {
        self.move_to_inbox(key);
        let meta = self.session_meta.entry(key.to_string()).or_default();
        meta.hibernated_indefinitely = true;
        meta.hibernate_wake_on_reply = wake_on_reply;
        meta.hibernate_reply_boundary = Some(hibernate_boundary(summary));
    }

    /// True while a session waits in hibernation, timed or indefinite.
    fn is_hibernating(&self, key: &str) -> bool {
        self.session_meta
            .get(key)
            .is_some_and(|m| m.hibernated_indefinitely || m.remind_at_ms.is_some())
    }

    pub fn dissolve_session(&mut self, key: &str, now_ms: i64) {
        self.move_to_inbox(key);
        self.session_meta
            .entry(key.to_string())
            .or_default()
            .dissolved_at_ms = Some(now_ms);
    }

    pub fn wake_due_sessions(&mut self, now_ms: i64) -> bool {
        let due: Vec<(String, i64)> = self
            .session_meta
            .iter()
            .filter(|(_, m)| m.dissolved_at_ms.is_none())
            .filter_map(|(key, m)| {
                m.remind_at_ms
                    .filter(|&at| at <= now_ms)
                    .map(|at| (key.clone(), at))
            })
            .collect();
        for (key, at) in &due {
            self.wake_session_at(key, *at);
        }
        !due.is_empty()
    }

    /// Returns a hibernated chat to the Inbox and stamps when it woke.
    fn wake_session_at(&mut self, key: &str, woke_at_ms: i64) {
        self.move_to_inbox(key);
        self.session_meta
            .entry(key.to_string())
            .or_default()
            .woke_at_ms = Some(woke_at_ms);
    }

    pub fn reminder_due(&self, key: &str, now_ms: i64) -> bool {
        self.session_meta
            .get(key)
            .and_then(|m| m.remind_at_ms)
            .is_some_and(|at| at <= now_ms)
    }

    /// Only future reminders need a timer; a due one already counts as woken.
    /// Overdue workspace snoozes still need one wake to clear their persisted flags.
    pub fn next_deadline_ms(&self, now_ms: i64) -> Option<i64> {
        self.session_meta
            .values()
            .filter_map(|m| m.remind_at_ms)
            .filter(|&at| at > now_ms)
            .chain(
                self.workspaces
                    .iter()
                    .filter(|w| !w.archived)
                    .filter_map(|w| w.snoozed_until_ms),
            )
            .min()
    }

    /// Applies the workspace names the legacy `multiprompt` server recorded for live sessions.
    ///
    /// `hints` pairs each live session key with the server-side workspace name for that chat.
    /// A hint only ever places a session into a workspace the user already has. A name with no
    /// active workspace is skipped, so a deleted or outdated legacy workspace stays gone and
    /// never comes back on the next sync. Manual assignments and folder matches take precedence;
    /// existing server-hint assignments may follow a newer hint.
    ///
    /// Returns the number of sessions whose workspace changed.
    pub fn apply_server_workspace_hints<S: AsRef<str>>(&mut self, hints: &[(String, S)]) -> usize {
        let mut assigned = 0;
        for (session_key, name) in hints {
            let Ok(name) = canonical_workspace_name(name.as_ref()) else {
                continue;
            };
            let explicit = self
                .session_meta
                .get(session_key)
                .filter(|m| m.workspace_source != WorkspaceAssignmentSource::ServerHint)
                .and_then(|m| m.workspace_id.as_deref())
                .is_some_and(|id| id == DEFAULT_WORKSPACE_ID || self.is_real_workspace_id(id));
            if explicit {
                continue;
            }
            let Some(workspace_id) = self.active_workspace_id_by_name(&name) else {
                continue;
            };
            let meta = self.session_meta.entry(session_key.clone()).or_default();
            if meta.workspace_id.as_deref() != Some(workspace_id.as_str()) {
                meta.workspace_id = Some(workspace_id);
                meta.workspace_source = WorkspaceAssignmentSource::ServerHint;
                meta.group_id = None;
                assigned += 1;
            }
        }
        if assigned > 0 {
            self.prune_empty_groups();
        }
        assigned
    }

    /// Returns the id of the non-archived workspace named `name`, if the user has one.
    ///
    /// Server hints only ever route a session into a workspace that already exists. Creating
    /// one here would resurrect a workspace the user deleted, or re-add an outdated legacy
    /// name, on every sync.
    fn active_workspace_id_by_name(&self, name: &str) -> Option<String> {
        self.workspaces
            .iter()
            .find(|w| !w.archived && w.name.eq_ignore_ascii_case(name))
            .map(|w| w.id.clone())
    }

    /// Restores legacy aliases before applying folder rules and server hints.
    pub fn reconcile_live_sessions<'a, I>(&mut self, sessions: I) -> usize
    where
        I: IntoIterator<Item = (&'a str, &'a SessionSummary)>,
    {
        let sessions: Vec<_> = sessions.into_iter().collect();
        let keys: Vec<_> = sessions
            .iter()
            .map(|(host, summary)| canonical_session_key(host, summary.agent, &summary.id))
            .collect();
        self.reconcile_live_session_keys(&keys) + self.reapply_folder_routing(sessions)
    }

    pub fn reconcile_session(&mut self, host: &str, summary: &SessionSummary) -> usize {
        let key = canonical_session_key(host, summary.agent, &summary.id);
        let before = self.session_meta.get(&key).cloned().unwrap_or_default();
        // A manual move sticks against folder rules, including a manual move back
        // to the `General` unassigned bucket.
        if before.workspace_source == WorkspaceAssignmentSource::Manual
            && before
                .workspace_id
                .as_deref()
                .is_some_and(|id| id == DEFAULT_WORKSPACE_ID || self.is_real_workspace_id(id))
        {
            return 0;
        }
        let assignment = summary
            .cwd
            .as_deref()
            .and_then(|cwd| self.match_folder_workspace(host, cwd))
            .map(|id| (Some(id), WorkspaceAssignmentSource::Folder))
            .or_else(|| {
                let name = canonical_workspace_name(summary.workspace.as_deref()?).ok()?;
                let workspace_id = self.active_workspace_id_by_name(&name)?;
                Some((
                    Some(workspace_id),
                    WorkspaceAssignmentSource::ServerHint,
                ))
            });
        let (workspace_id, source) = match assignment {
            Some(assignment) => assignment,
            None if before.workspace_source == WorkspaceAssignmentSource::Folder => {
                (None, WorkspaceAssignmentSource::Manual)
            }
            None => return 0,
        };
        let meta = self.session_meta.entry(key).or_default();
        if meta.workspace_id != workspace_id {
            meta.group_id = None;
        }
        meta.workspace_id = workspace_id;
        meta.workspace_source = source;
        let changed = usize::from(*meta != before);
        if changed > 0 {
            self.prune_empty_groups();
        }
        changed
    }

    /// Places a Room in the workspace most of its member bots belong to (ties go to the
    /// earlier member), so a Room of Hypertask bots lands in Hypertask. A manual move sticks.
    /// Returns `true` when the Room's workspace changed.
    pub fn reconcile_room_workspace(&mut self, room_key: &str, member_keys: &[String]) -> bool {
        let before = self.session_meta.get(room_key).cloned().unwrap_or_default();
        if before.workspace_source == WorkspaceAssignmentSource::Manual
            && before
                .workspace_id
                .as_deref()
                .is_some_and(|id| id == DEFAULT_WORKSPACE_ID || self.is_real_workspace_id(id))
        {
            return false;
        }
        let mut counts: Vec<(String, usize)> = Vec::new();
        for key in member_keys {
            let ws = self.effective_workspace_id(key);
            if !self.is_real_workspace_id(&ws) {
                continue;
            }
            match counts.iter_mut().find(|(id, _)| *id == ws) {
                Some((_, n)) => *n += 1,
                None => counts.push((ws, 1)),
            }
        }
        // `max_by_key` keeps the last maximum, so scan in reverse to prefer earlier members.
        let derived = counts
            .into_iter()
            .rev()
            .max_by_key(|(_, n)| *n)
            .map(|(id, _)| id);
        if derived.is_none() && before.workspace_id.is_none() {
            return false;
        }
        let meta = self.session_meta.entry(room_key.to_string()).or_default();
        if meta.workspace_id != derived {
            meta.group_id = None;
        }
        meta.workspace_id = derived;
        meta.workspace_source = WorkspaceAssignmentSource::ServerHint;
        let changed = *meta != before;
        if changed {
            self.prune_empty_groups();
        }
        changed
    }

    /// Restores imported state when host aliases or legacy agent guesses differ from live keys.
    pub fn reconcile_live_session_keys(&mut self, live_keys: &[String]) -> usize {
        let mut by_sid: HashMap<String, Vec<String>> = HashMap::new();
        for key in self
            .session_meta
            .keys()
            .chain(self.session_titles.keys())
            .chain(self.inbox_excluded.iter())
        {
            let Some((_, _, sid)) = parse_session_key(key) else {
                continue;
            };
            // View history alone must not compete with an imported workspace assignment.
            let has_metadata = self.session_meta.get(key).is_some_and(|m| {
                m.workspace_id.is_some()
                    || m.pinned
                    || m.starred_pinned
                    || m.pin_overridden
                    || m.starred_pin_overridden
                    || m.muted
            }) || self.session_titles.contains_key(key)
                || self.inbox_excluded.contains(key);
            if sid.len() >= 8 && has_metadata {
                let keys = by_sid.entry(sid.to_string()).or_default();
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
        let favorite_sids: HashSet<String> = self
            .favorites
            .iter()
            .filter_map(|key| parse_session_key(key))
            .filter(|(_, _, sid)| sid.len() >= 8)
            .map(|(_, _, sid)| sid.to_string())
            .collect();

        let mut updated = 0;
        for live_key in live_keys {
            let Some((_, live_agent, sid)) = parse_session_key(live_key) else {
                continue;
            };
            if sid.len() < 8 {
                continue;
            }
            let mut changed = false;
            if !self
                .session_meta
                .get(live_key)
                .is_some_and(|m| m.workspace_id.is_some())
            {
                let candidates: Vec<_> = by_sid
                    .get(sid)
                    .into_iter()
                    .flatten()
                    .filter(|key| *key != live_key)
                    .collect();
                let same_agent: Vec<_> = candidates
                    .iter()
                    .copied()
                    .filter(|key| {
                        parse_session_key(key).is_some_and(|(_, agent, _)| agent == live_agent)
                    })
                    .collect();
                let preferred = if same_agent.is_empty() {
                    &candidates
                } else {
                    &same_agent
                };
                if let [source] = preferred.as_slice() {
                    let mut meta = self.session_meta.get(live_key).cloned().unwrap_or_default();
                    let before = meta.clone();
                    if let Some(imported) = self.session_meta.get(*source) {
                        meta.workspace_source = imported.workspace_source;
                        meta.workspace_id = imported
                            .workspace_id
                            .clone()
                            .filter(|id| self.workspace_by_id(id).is_some());
                        if !meta.pin_overridden {
                            meta.pinned = if imported.pin_overridden {
                                imported.pinned
                            } else {
                                meta.pinned || imported.pinned
                            };
                            meta.pin_overridden = imported.pin_overridden;
                        }
                        if !meta.starred_pin_overridden {
                            meta.starred_pinned = if imported.starred_pin_overridden {
                                imported.starred_pinned
                            } else {
                                meta.starred_pinned || imported.starred_pinned
                            };
                            meta.starred_pin_overridden = imported.starred_pin_overridden;
                        }
                        meta.muted |= imported.muted;
                    }
                    if meta != before {
                        self.session_meta.insert(live_key.clone(), meta);
                        changed = true;
                    }
                    if self.inbox_excluded.contains(*source) {
                        changed |= self.inbox_excluded.insert(live_key.clone());
                    }
                    if !self.session_titles.contains_key(live_key)
                        && let Some(title) = self.session_titles.get(*source).cloned()
                    {
                        self.session_titles.insert(live_key.clone(), title);
                        changed = true;
                    }
                }
            }
            if favorite_sids.contains(sid) {
                changed |= self.favorites.insert(live_key.clone());
            }
            updated += usize::from(changed);
        }
        updated
    }

    pub fn ensure_default_workspace(&mut self) -> bool {
        if self.workspaces.iter().any(|w| !w.archived && !w.snoozed) {
            return false;
        }
        self.ensure_general_workspace()
    }

    /// Ensures the General move target is available even when other workspaces are active.
    pub fn ensure_general_workspace(&mut self) -> bool {
        if let Some(ws) = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == DEFAULT_WORKSPACE_ID)
        {
            let changed = ws.archived || ws.snoozed || ws.snoozed_until_ms.is_some();
            ws.archived = false;
            ws.snoozed = false;
            ws.snoozed_until_ms = None;
            return changed;
        }
        let next_pos = self.workspaces.len();
        self.workspaces.push(Workspace {
            id: DEFAULT_WORKSPACE_ID.to_string(),
            name: DEFAULT_WORKSPACE_NAME.to_string(),
            color: None,
            archived: false,
            snoozed: false,
            snoozed_until_ms: None,
            position: next_pos,
            last_active_session: None,
            favicon: None,
            folders: Vec::new(),
            own_browser_profile: false,
            own_browser_profile_overridden: false,
        });
        true
    }

    /// Returns non-archived, non-snoozed workspaces ordered by `(position, original_index)`.
    pub fn visible_workspaces(&self, now_ms: i64) -> Vec<&Workspace> {
        let mut indexed: Vec<(usize, &Workspace)> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| !w.archived && !w.is_snoozed_at(now_ms))
            .collect();
        indexed.sort_by_key(|(idx, w)| (w.position, *idx));
        indexed.into_iter().map(|(_, w)| w).collect()
    }

    /// Returns non-archived workspaces whose name the user may change, ordered
    /// by `(position, original_index)`. Excludes the Starred view and the
    /// reserved "Other" workspace that [`Self::rename_workspace`] refuses.
    pub fn renamable_workspaces(&self) -> Vec<&Workspace> {
        let mut indexed: Vec<(usize, &Workspace)> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| w.is_renamable())
            .collect();
        indexed.sort_by_key(|(idx, w)| (w.position, *idx));
        indexed.into_iter().map(|(_, w)| w).collect()
    }

    /// Returns non-archived workspaces that are currently snoozed at `now_ms`.
    pub fn snoozed_workspaces(&self, now_ms: i64) -> Vec<&Workspace> {
        let mut indexed: Vec<(usize, &Workspace)> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| !w.archived && w.is_snoozed_at(now_ms))
            .collect();
        indexed.sort_by_key(|(idx, w)| (w.position, *idx));
        indexed.into_iter().map(|(_, w)| w).collect()
    }

    /// Maps `Alt+1` -> `ALL_WORKSPACES_ID`, `Alt+2..9` -> first 8 visible workspaces (`0..7`).
    pub fn resolve_alt_digit(&self, digit: u8, now_ms: i64) -> Option<String> {
        match digit {
            1 => Some(ALL_WORKSPACES_ID.to_string()),
            2..=9 => self
                .visible_workspaces(now_ms)
                .get((digit - 2) as usize)
                .map(|w| w.id.clone()),
            _ => None,
        }
    }

    /// Cycles across `[ALL_WORKSPACES_ID, STARRED_WORKSPACE_ID, visible_workspaces...]` by `delta` (wrapping).
    pub fn cycle_workspace_id(&self, current_id: &str, delta: isize, now_ms: i64) -> String {
        let mut ring = Vec::with_capacity(self.workspaces.len() + 2);
        ring.push(ALL_WORKSPACES_ID.to_string());
        ring.push(STARRED_WORKSPACE_ID.to_string());
        for ws in self.visible_workspaces(now_ms) {
            ring.push(ws.id.clone());
        }
        let len = ring.len() as isize;
        let current_idx = ring.iter().position(|id| id == current_id).unwrap_or(0) as isize;
        let step = delta.rem_euclid(len);
        let next_idx = (current_idx + step).rem_euclid(len) as usize;
        ring[next_idx].clone()
    }

    pub fn workspace_by_id(&self, id: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub fn default_workspace_id(&self) -> String {
        self.workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| !w.archived && !w.snoozed)
            .min_by_key(|(idx, w)| (w.position, *idx))
            .or_else(|| {
                self.workspaces
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| !w.archived)
                    .min_by_key(|(idx, w)| (w.position, *idx))
            })
            .map(|(_, w)| w.id.clone())
            .or_else(|| self.workspaces.first().map(|w| w.id.clone()))
            .unwrap_or_else(|| DEFAULT_WORKSPACE_ID.to_string())
    }

    pub fn create_workspace(
        &mut self,
        name: &str,
        color: Option<String>,
    ) -> std::result::Result<Workspace, WorkspaceError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(WorkspaceError::EmptyName);
        }
        if trimmed.eq_ignore_ascii_case(RESERVED_OTHER_NAME) {
            return Err(WorkspaceError::ReservedName);
        }
        let clean_name = truncate_chars(trimmed, MAX_WORKSPACE_NAME_CHARS);
        let id = self.generate_unique_workspace_id(&clean_name);
        let ws = Workspace {
            id,
            name: clean_name,
            color,
            archived: false,
            snoozed: false,
            snoozed_until_ms: None,
            position: self.workspaces.len(),
            last_active_session: None,
            favicon: None,
            folders: Vec::new(),
            own_browser_profile: false,
            own_browser_profile_overridden: false,
        };
        self.workspaces.push(ws.clone());
        Ok(ws)
    }

    fn generate_unique_workspace_id(&self, name: &str) -> String {
        let mut slug = String::new();
        let mut prev_dash = false;
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                prev_dash = false;
            } else if !prev_dash && !slug.is_empty() {
                slug.push('-');
                prev_dash = true;
            }
        }
        let slug = slug.trim_matches('-').to_string();
        let base = if slug.is_empty() || slug == STARRED_WORKSPACE_ID {
            "ws".to_string()
        } else {
            slug
        };

        if base != STARRED_WORKSPACE_ID
            && !self
                .workspaces
                .iter()
                .any(|w| w.id.eq_ignore_ascii_case(&base))
        {
            return base;
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if candidate != STARRED_WORKSPACE_ID
                && !self
                    .workspaces
                    .iter()
                    .any(|w| w.id.eq_ignore_ascii_case(&candidate))
            {
                return candidate;
            }
            suffix += 1;
        }
    }

    pub fn set_workspace_own_browser_profile(
        &mut self,
        workspace_id: &str,
        own: bool,
    ) -> Option<bool> {
        if !self.is_real_workspace_id(workspace_id) {
            return None;
        }
        let workspace = self.workspaces.iter_mut().find(|w| w.id == workspace_id)?;
        workspace.own_browser_profile = own;
        workspace.own_browser_profile_overridden = true;
        Some(own)
    }

    pub fn rename_workspace(
        &mut self,
        id: &str,
        new_name: &str,
    ) -> std::result::Result<(), WorkspaceError> {
        if id == DEFAULT_WORKSPACE_ID {
            return Err(WorkspaceError::ReservedName);
        }
        let ws = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;

        if ws.name.trim().eq_ignore_ascii_case(RESERVED_OTHER_NAME) {
            return Err(WorkspaceError::ReservedName);
        }
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(WorkspaceError::EmptyName);
        }
        if trimmed.eq_ignore_ascii_case(RESERVED_OTHER_NAME) {
            return Err(WorkspaceError::ReservedName);
        }
        ws.name = truncate_chars(trimmed, MAX_WORKSPACE_NAME_CHARS);
        Ok(())
    }

    pub fn set_workspace_color(
        &mut self,
        id: &str,
        color: Option<String>,
    ) -> std::result::Result<(), WorkspaceError> {
        let ws = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        ws.color = color;
        Ok(())
    }

    pub fn reorder_workspace(
        &mut self,
        id: &str,
        new_index: usize,
    ) -> std::result::Result<(), WorkspaceError> {
        if id == DEFAULT_WORKSPACE_ID {
            return Err(WorkspaceError::NotFound(id.to_string()));
        }
        let idx = self
            .workspaces
            .iter()
            .position(|w| w.id == id)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        let ws = self.workspaces.remove(idx);
        let clamped = new_index.min(self.workspaces.len());
        self.workspaces.insert(clamped, ws);
        self.normalize_workspace_positions();
        Ok(())
    }

    /// Moves a real workspace one slot up or down in the real-workspace order and
    /// returns whether the list actually changed. `General`, `All`, `Starred` and
    /// archived workspaces keep their slots.
    pub fn move_workspace(
        &mut self,
        id: &str,
        delta: isize,
    ) -> std::result::Result<bool, WorkspaceError> {
        if id == DEFAULT_WORKSPACE_ID || id == ALL_WORKSPACES_ID || id == STARRED_WORKSPACE_ID {
            return Err(WorkspaceError::NotFound(id.to_string()));
        }
        let mut order: Vec<String> = self
            .real_workspaces()
            .iter()
            .map(|w| w.id.clone())
            .collect();
        let Some(index) = order.iter().position(|candidate| candidate == id) else {
            return Err(WorkspaceError::NotFound(id.to_string()));
        };
        let target = index as isize + delta;
        if target < 0 || target as usize >= order.len() {
            return Ok(false);
        }
        order.swap(index, target as usize);
        self.apply_real_workspace_order(&order);
        Ok(true)
    }

    /// Moves a real workspace to `target` in the real-workspace order (drag and drop)
    /// and returns whether the list changed. A target past the end lands last.
    /// `General`, `All`, `Starred` and archived workspaces never move.
    pub fn move_workspace_to(
        &mut self,
        id: &str,
        target: usize,
    ) -> std::result::Result<bool, WorkspaceError> {
        let mut order: Vec<String> = self
            .real_workspaces()
            .iter()
            .map(|w| w.id.clone())
            .collect();
        let Some(index) = order.iter().position(|candidate| candidate == id) else {
            return Err(WorkspaceError::NotFound(id.to_string()));
        };
        let target = target.min(order.len() - 1);
        if target == index {
            return Ok(false);
        }
        let moved = order.remove(index);
        order.insert(target, moved);
        self.apply_real_workspace_order(&order);
        Ok(true)
    }

    /// Writes `order` into the slots the real workspaces already occupy, so reordering
    /// never disturbs the `General` bucket or an archived workspace.
    fn apply_real_workspace_order(&mut self, order: &[String]) {
        if !self.inbox_settings.split_order.is_empty() {
            // Pin every entry's current slot first, so the positions this move changes
            // cannot shift entries the saved order has not recorded yet.
            self.inbox_settings.split_order = self.ordered_workspace_ids(now_unix_ms());
        }
        let slots: Vec<usize> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                !w.archived
                    && w.id != DEFAULT_WORKSPACE_ID
                    && w.id != ALL_WORKSPACES_ID
                    && w.id != STARRED_WORKSPACE_ID
            })
            .map(|(index, _)| index)
            .collect();
        let mut reordered: Vec<Workspace> = order
            .iter()
            .filter_map(|id| self.workspaces.iter().find(|w| &w.id == id).cloned())
            .collect();
        let mut remaining = order.len();
        for slot in slots {
            if remaining == 0 {
                break;
            }
            self.workspaces[slot] = reordered.remove(0);
            remaining -= 1;
        }
        self.normalize_workspace_positions();
        self.sync_split_order_real_slots();
    }

    /// After a real-workspace-only move, the real workspaces in a saved unified order
    /// take their new relative order and every other entry keeps its slot.
    fn sync_split_order_real_slots(&mut self) {
        let saved = &self.inbox_settings.split_order;
        if saved.is_empty() {
            return;
        }
        let real: Vec<String> = self
            .real_workspaces()
            .into_iter()
            .filter(|w| saved.contains(&w.id))
            .map(|w| w.id.clone())
            .collect();
        let mut moved = real.iter();
        let next: Vec<String> = saved
            .iter()
            .map(|id| {
                let next = real.contains(id).then(|| moved.next()).flatten();
                next.unwrap_or(id).clone()
            })
            .collect();
        self.inbox_settings.split_order = next;
    }

    /// Workspaces that take part in the unified order: `General` and every
    /// non-archived, non-snoozed real workspace, by position.
    fn orderable_workspaces(&self, now_ms: i64) -> Vec<&Workspace> {
        self.visible_workspaces(now_ms)
            .into_iter()
            .filter(|w| w.id != ALL_WORKSPACES_ID && w.id != STARRED_WORKSPACE_ID)
            .collect()
    }

    /// System views (`Frequent`/`All` per `frequent_first`, then `Favorites` and
    /// `Proactive`), then the workspaces by position, then `General` last.
    fn default_workspace_order(&self, now_ms: i64) -> Vec<String> {
        let system = if self.inbox_settings.frequent_first {
            [
                FREQUENT_SPLIT_ID,
                ALL_WORKSPACES_ID,
                STARRED_WORKSPACE_ID,
                PROACTIVE_WORKSPACE_ID,
            ]
        } else {
            [
                ALL_WORKSPACES_ID,
                FREQUENT_SPLIT_ID,
                STARRED_WORKSPACE_ID,
                PROACTIVE_WORKSPACE_ID,
            ]
        };
        let workspaces = self.orderable_workspaces(now_ms);
        let mut order: Vec<String> = system.into_iter().map(String::from).collect();
        order.extend(
            workspaces
                .iter()
                .filter(|w| w.id != DEFAULT_WORKSPACE_ID)
                .map(|w| w.id.clone()),
        );
        if workspaces.iter().any(|w| w.id == DEFAULT_WORKSPACE_ID) {
            order.push(DEFAULT_WORKSPACE_ID.to_string());
        }
        order
    }

    /// The saved order with archived, snoozed and deleted workspaces dropped. An entry
    /// the saved order has never seen (a new or restored workspace) lands right after
    /// the entry that precedes it in the default order, so a new workspace joins the
    /// end of the workspaces and stays ahead of a trailing `General`.
    fn ordered_workspace_ids(&self, now_ms: i64) -> Vec<String> {
        let default = self.default_workspace_order(now_ms);
        let saved = &self.inbox_settings.split_order;
        if saved.is_empty() {
            return default;
        }
        let mut order: Vec<String> = Vec::with_capacity(default.len());
        for id in saved {
            if default.contains(id) && !order.contains(id) {
                order.push(id.clone());
            }
        }
        for (index, id) in default.iter().enumerate() {
            if order.contains(id) {
                continue;
            }
            let at = default[..index]
                .iter()
                .rev()
                .find_map(|prev| order.iter().position(|o| o == prev))
                .map_or(0, |p| p + 1);
            order.insert(at, id.clone());
        }
        order
    }

    /// The unified order of `Frequent`, `All`, `Favorites`, `Proactive`, `General` and the
    /// active workspaces. The Inbox split bar, the Sidebar workspace switcher and Settings ->
    /// Workspaces all read it. `include_disabled` keeps system views the user turned off.
    pub fn ordered_workspace_entries(
        &self,
        now_ms: i64,
        include_disabled: bool,
    ) -> Vec<OrderedWorkspaceEntry> {
        let flags = &self.inbox_settings;
        self.ordered_workspace_ids(now_ms)
            .into_iter()
            .filter_map(|id| {
                let (name, system, enabled) = match id.as_str() {
                    FREQUENT_SPLIT_ID => ("Frequent".to_string(), true, flags.frequent),
                    ALL_WORKSPACES_ID => ("All".to_string(), true, flags.all),
                    STARRED_WORKSPACE_ID => ("Favorites".to_string(), true, flags.favorites),
                    PROACTIVE_WORKSPACE_ID => ("Proactive".to_string(), true, flags.proactive),
                    DEFAULT_WORKSPACE_ID => {
                        (DEFAULT_WORKSPACE_NAME.to_string(), true, flags.general)
                    }
                    _ => (self.workspace_by_id(&id)?.name.clone(), false, true),
                };
                (include_disabled || enabled).then_some(OrderedWorkspaceEntry {
                    id,
                    name,
                    system,
                    enabled,
                })
            })
            .collect()
    }

    /// Moves any entry of the unified order one slot up or down and returns whether the
    /// order changed.
    pub fn move_ordered_workspace(&mut self, id: &str, delta: isize, now_ms: i64) -> bool {
        let order = self.ordered_workspace_ids(now_ms);
        let Some(index) = order.iter().position(|candidate| candidate == id) else {
            return false;
        };
        let target = index as isize + delta;
        if target < 0 || target as usize >= order.len() {
            return false;
        }
        self.move_ordered_workspace_to(id, target as usize, now_ms)
    }

    /// Moves any entry of the unified order to `target` (drag and drop) and returns
    /// whether the order changed. A target past the end lands last.
    pub fn move_ordered_workspace_to(&mut self, id: &str, target: usize, now_ms: i64) -> bool {
        let mut order = self.ordered_workspace_ids(now_ms);
        let Some(index) = order.iter().position(|candidate| candidate == id) else {
            return false;
        };
        let target = target.min(order.len() - 1);
        if target == index {
            return false;
        }
        let moved = order.remove(index);
        order.insert(target, moved);
        self.apply_ordered_workspace_ids(order);
        true
    }

    /// Saves `order` as the unified order, keeps `frequent_first` in step for older
    /// readers, and gives the listed workspaces matching positions so `Alt+2..9` follow
    /// it. Archived and snoozed workspaces keep their slots.
    fn apply_ordered_workspace_ids(&mut self, order: Vec<String>) {
        let rank = |id: &str| order.iter().position(|o| o == id);
        if let (Some(frequent), Some(all)) = (rank(FREQUENT_SPLIT_ID), rank(ALL_WORKSPACES_ID)) {
            self.inbox_settings.frequent_first = frequent < all;
        }
        let listed: Vec<&String> = order
            .iter()
            .filter(|id| {
                !matches!(
                    id.as_str(),
                    FREQUENT_SPLIT_ID
                        | ALL_WORKSPACES_ID
                        | STARRED_WORKSPACE_ID
                        | PROACTIVE_WORKSPACE_ID
                )
            })
            .collect();
        let slots: Vec<usize> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| listed.contains(&&w.id))
            .map(|(index, _)| index)
            .collect();
        let reordered: Vec<Workspace> = listed
            .iter()
            .filter_map(|id| self.workspace_by_id(id).cloned())
            .collect();
        if slots.len() == reordered.len() {
            for (slot, ws) in slots.into_iter().zip(reordered) {
                self.workspaces[slot] = ws;
            }
            self.normalize_workspace_positions();
        }
        self.inbox_settings.split_order = order;
    }

    /// True when `id` is the only entry still shown in the Inbox split bar and the
    /// Sidebar workspace switcher, so turning it off would leave nothing to open.
    pub fn is_last_enabled_workspace_entry(&self, id: &str, now_ms: i64) -> bool {
        self.ordered_workspace_entries(now_ms, false)
            .iter()
            .all(|entry| entry.id == id)
    }

    /// Turns a system view (see [`is_system_workspace_id`]) on or off in the
    /// Inbox split bar and the Sidebar workspace switcher. Refuses to turn off the last
    /// entry still on. Returns whether the setting changed.
    pub fn set_system_workspace_enabled(&mut self, id: &str, enabled: bool, now_ms: i64) -> bool {
        if !enabled && self.is_last_enabled_workspace_entry(id, now_ms) {
            return false;
        }
        let flags = &mut self.inbox_settings;
        let flag = match id {
            FREQUENT_SPLIT_ID => &mut flags.frequent,
            ALL_WORKSPACES_ID => &mut flags.all,
            STARRED_WORKSPACE_ID => &mut flags.favorites,
            PROACTIVE_WORKSPACE_ID => &mut flags.proactive,
            DEFAULT_WORKSPACE_ID => &mut flags.general,
            _ => return false,
        };
        if *flag == enabled {
            return false;
        }
        *flag = enabled;
        true
    }

    pub fn sort_workspaces_by_name(&mut self) {
        self.workspaces.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        self.normalize_workspace_positions();
    }

    pub(crate) fn normalize_workspace_positions(&mut self) {
        for (i, ws) in self.workspaces.iter_mut().enumerate() {
            ws.position = i;
        }
    }

    pub fn archive_workspace(&mut self, id: &str) -> std::result::Result<(), WorkspaceError> {
        if id == DEFAULT_WORKSPACE_ID {
            return Err(WorkspaceError::NotFound(id.to_string()));
        }
        let ws = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        ws.archived = true;
        ws.snoozed = false;
        ws.snoozed_until_ms = None;
        self.ensure_default_workspace();
        Ok(())
    }

    pub fn dissolve_workspace(
        &mut self,
        id: &str,
        session_keys: &[String],
        now_ms: i64,
    ) -> std::result::Result<(), WorkspaceError> {
        if !self.is_real_workspace_id(id) {
            return Err(WorkspaceError::NotFound(id.to_string()));
        }
        let keys: HashSet<String> = self
            .session_meta
            .keys()
            .chain(session_keys.iter())
            .filter(|key| self.effective_workspace_id(key) == id)
            .cloned()
            .collect();
        for key in keys {
            self.assign_session_workspace(&key, id);
            self.dissolve_session(&key, now_ms);
        }
        // Keep a landing workspace without restoring the one being dissolved.
        self.archive_workspace(id)
    }

    pub fn restore_workspace(&mut self, id: &str) -> std::result::Result<(), WorkspaceError> {
        if id == DEFAULT_WORKSPACE_ID || id == ALL_WORKSPACES_ID || id == STARRED_WORKSPACE_ID {
            return Err(WorkspaceError::NotFound(id.to_string()));
        }
        let ws = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        ws.archived = false;
        Ok(())
    }

    /// Archived real workspaces ordered by `(position, original_index)`.
    pub fn archived_workspaces(&self) -> Vec<&Workspace> {
        let mut archived: Vec<(usize, &Workspace)> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| w.archived && w.id != DEFAULT_WORKSPACE_ID)
            .collect();
        archived.sort_by_key(|(idx, w)| (w.position, *idx));
        archived.into_iter().map(|(_, w)| w).collect()
    }

    pub fn can_snooze_workspace(&self, id: &str, now_ms: i64) -> bool {
        let visible = self.visible_workspaces(now_ms);
        visible.len() > 1 && visible.iter().any(|w| w.id == id)
    }

    /// Snoozes a non-archived workspace until `until_ms` and returns the next visible workspace ID.
    pub fn snooze_workspace(
        &mut self,
        id: &str,
        until_ms: i64,
        now_ms: i64,
    ) -> std::result::Result<Option<String>, WorkspaceError> {
        let ws = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == id && !w.archived)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        ws.snoozed = true;
        ws.snoozed_until_ms = Some(until_ms);

        let next_visible = self
            .visible_workspaces(now_ms)
            .into_iter()
            .find(|w| w.id != id)
            .map(|w| w.id.clone());
        Ok(next_visible)
    }

    pub fn wake_workspace(&mut self, id: &str) -> bool {
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == id) {
            let was = ws.snoozed || ws.snoozed_until_ms.is_some();
            ws.snoozed = false;
            ws.snoozed_until_ms = None;
            return was;
        }
        false
    }

    /// Hibernates a real workspace and every chat in it that is not dissolved. `until`
    /// `None` keeps them hidden until [`Self::wake_hibernated_workspace`]; a time wakes
    /// them all then. Returns the next visible workspace ID.
    pub fn hibernate_workspace(
        &mut self,
        id: &str,
        sessions: &[SessionInput<'_>],
        until: Option<i64>,
        wake_on_reply: bool,
        now_ms: i64,
    ) -> std::result::Result<Option<String>, WorkspaceError> {
        if !self.is_real_workspace_id(id) {
            return Err(WorkspaceError::NotFound(id.to_string()));
        }
        for input in sessions {
            if self.effective_workspace_id(&input.key) != id
                || self.session_lifecycle(&input.key, input.summary, now_ms)
                    == SessionLifecycle::Dissolved
            {
                continue;
            }
            self.assign_session_workspace(&input.key, id);
            let (key, summary) = (&input.key, input.summary);
            match until {
                Some(at) => self.hibernate_session(key, summary, Some(at), None, wake_on_reply),
                None => self.hibernate_session_indefinite(key, summary, wake_on_reply),
            }
        }
        let ws = self
            .workspaces
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;
        ws.snoozed = true;
        ws.snoozed_until_ms = until;
        Ok(self
            .visible_workspaces(now_ms)
            .into_iter()
            .find(|w| w.id != id)
            .map(|w| w.id.clone()))
    }

    /// Wakes a workspace and returns every hibernated chat in it to the Inbox.
    /// Returns how many chats came back.
    pub fn wake_hibernated_workspace(
        &mut self,
        id: &str,
    ) -> std::result::Result<usize, WorkspaceError> {
        if self.workspace_by_id(id).is_none() {
            return Err(WorkspaceError::NotFound(id.to_string()));
        }
        self.wake_workspace(id);
        let keys: Vec<String> = self
            .session_meta
            .iter()
            .filter(|(_, m)| m.dissolved_at_ms.is_none())
            .filter(|(key, _)| self.is_hibernating(key) && self.effective_workspace_id(key) == id)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &keys {
            self.move_to_inbox(key);
        }
        Ok(keys.len())
    }

    /// True for a workspace hibernated with no wake time.
    pub fn is_workspace_hibernated_indefinitely(&self, id: &str) -> bool {
        self.workspace_by_id(id)
            .is_some_and(|w| !w.archived && w.snoozed && w.snoozed_until_ms.is_none())
    }

    /// Wakes all snoozed workspaces whose `snoozed_until_ms <= now_ms` (inclusive boundary)
    /// and returns their chats to the Inbox, stamped with the workspace's wake time. Chat
    /// reminders still in the future stay.
    pub fn wake_due_workspaces(&mut self, now_ms: i64) -> Vec<String> {
        let mut woken: Vec<(String, i64)> = Vec::new();
        for ws in &mut self.workspaces {
            if let Some(until) = ws.snoozed_until_ms
                && until <= now_ms
            {
                ws.snoozed = false;
                ws.snoozed_until_ms = None;
                woken.push((ws.id.clone(), until));
            }
        }
        if woken.is_empty() {
            return Vec::new();
        }
        let due: Vec<(String, i64)> = self
            .session_meta
            .iter()
            .filter(|(_, m)| {
                m.dissolved_at_ms.is_none()
                    && (m.hibernated_indefinitely
                        || m.remind_at_ms.is_some_and(|at| at <= now_ms))
            })
            .filter_map(|(key, _)| {
                let ws_id = self.effective_workspace_id(key);
                woken
                    .iter()
                    .find(|(id, _)| *id == ws_id)
                    .map(|&(_, until)| (key.clone(), until))
            })
            .collect();
        for (key, until) in &due {
            self.wake_session_at(key, *until);
        }
        woken.into_iter().map(|(id, _)| id).collect()
    }

    /// Clears due reminders that builds before v0.1.511 left behind when a timed workspace
    /// hibernation woke: two or more note-less chats in one awake real workspace sharing
    /// the same wake time before [`LEGACY_WORKSPACE_WAKE_CUTOFF_MS`]. A lone chat reminder,
    /// a reminder with a note and a future reminder are kept. Returns how many chats were
    /// cleared.
    pub fn clear_stale_workspace_wake_reminders(&mut self, now_ms: i64) -> usize {
        let mut batches: HashMap<(String, i64), Vec<String>> = HashMap::new();
        for (key, meta) in &self.session_meta {
            let Some(at) = meta.remind_at_ms else {
                continue;
            };
            if at > now_ms
                || at >= LEGACY_WORKSPACE_WAKE_CUTOFF_MS
                || meta.reminder_note.is_some()
                || meta.dissolved_at_ms.is_some()
            {
                continue;
            }
            let ws_id = self.effective_workspace_id(key);
            let awake = self.is_real_workspace_id(&ws_id)
                && self
                    .workspace_by_id(&ws_id)
                    .is_some_and(|ws| !ws.archived && !ws.is_snoozed_at(now_ms));
            if awake {
                batches.entry((ws_id, at)).or_default().push(key.clone());
            }
        }
        let stale: Vec<String> = batches
            .into_values()
            .filter(|keys| keys.len() >= 2)
            .flatten()
            .collect();
        for key in &stale {
            self.set_reminder(key, None, None);
            if let Some(meta) = self.session_meta.get_mut(key) {
                meta.hibernated_indefinitely = false;
                meta.hibernate_wake_on_reply = false;
            }
        }
        stale.len()
    }

    pub fn delete_workspace(
        &mut self,
        id: &str,
        move_sessions_to: Option<&str>,
    ) -> std::result::Result<DeleteWorkspaceOutcome, WorkspaceError> {
        if id == STARRED_WORKSPACE_ID || id == ALL_WORKSPACES_ID || id == DEFAULT_WORKSPACE_ID {
            return Err(WorkspaceError::CannotDeleteStarred);
        }
        let ws_idx = self
            .workspaces
            .iter()
            .position(|w| w.id == id)
            .ok_or_else(|| WorkspaceError::NotFound(id.to_string()))?;

        let ensured_general =
            move_sessions_to == Some(DEFAULT_WORKSPACE_ID) && self.ensure_general_workspace();
        let session_count = self
            .session_meta
            .values()
            .filter(|m| m.workspace_id.as_deref() == Some(id))
            .count();

        let (moved_sessions, moved_to) = if session_count == 0 {
            let removed_group_ids: HashSet<String> = self
                .groups
                .iter()
                .filter(|g| g.workspace_id == id)
                .map(|g| g.id.clone())
                .collect();
            self.groups.retain(|g| g.workspace_id != id);
            if !removed_group_ids.is_empty() {
                for meta in self.session_meta.values_mut() {
                    if meta
                        .group_id
                        .as_ref()
                        .is_some_and(|gid| removed_group_ids.contains(gid))
                    {
                        meta.group_id = None;
                    }
                }
            }
            (0, None)
        } else {
            let target_id =
                move_sessions_to.ok_or(WorkspaceError::NonEmptyRequiresTarget { session_count })?;
            if target_id == id || target_id == STARRED_WORKSPACE_ID {
                return Err(WorkspaceError::InvalidMoveTarget(target_id.to_string()));
            }
            let target_valid = self
                .workspaces
                .iter()
                .any(|w| w.id == target_id && !w.archived);
            if !target_valid {
                return Err(WorkspaceError::InvalidMoveTarget(target_id.to_string()));
            }

            for meta in self.session_meta.values_mut() {
                if meta.workspace_id.as_deref() == Some(id) {
                    meta.workspace_id = Some(target_id.to_string());
                    meta.workspace_source = WorkspaceAssignmentSource::Manual;
                }
            }
            for group in &mut self.groups {
                if group.workspace_id == id {
                    group.workspace_id = target_id.to_string();
                }
            }
            (session_count, Some(target_id.to_string()))
        };

        self.workspaces.remove(ws_idx);
        let created_default_general = self.ensure_default_workspace() || ensured_general;
        self.normalize_workspace_positions();

        Ok(DeleteWorkspaceOutcome {
            deleted_id: id.to_string(),
            moved_sessions,
            moved_to,
            created_default_general,
        })
    }

    // =========================================================================
    // Session Titles (`F2` rename), Assignments, Favorites, Pins, Groups
    // =========================================================================

    pub fn effective_title<'a>(&'a self, session_key: &str, fallback_title: &'a str) -> &'a str {
        self.session_titles
            .get(session_key)
            .map(|o| o.title.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or(fallback_title)
    }

    pub fn apply_session_rename(&mut self, session_key: &str, raw: &str) -> Option<String> {
        let clean = canonicalize_session_title(raw)?;
        self.session_titles.insert(
            session_key.to_string(),
            SessionTitleOverride {
                title: clean.clone(),
                manual: true,
            },
        );
        Some(clean)
    }

    pub fn assign_session_workspace(&mut self, session_key: &str, workspace_id: &str) {
        let meta = self
            .session_meta
            .entry(session_key.to_string())
            .or_default();
        meta.workspace_source = WorkspaceAssignmentSource::Manual;
        if meta.workspace_id.as_deref() != Some(workspace_id) {
            meta.workspace_id = Some(workspace_id.to_string());
            meta.group_id = None;
            self.prune_empty_groups();
        }
    }

    /// Files `to` in the same workspace as `from`, for the same reason, and leaves `from` alone.
    pub fn copy_session_workspace(&mut self, from: &str, to: &str) {
        let Some((workspace_id, source)) = self
            .session_meta
            .get(from)
            .map(|meta| (meta.workspace_id.clone(), meta.workspace_source))
        else {
            return;
        };
        let meta = self.session_meta.entry(to.to_string()).or_default();
        if meta.workspace_id != workspace_id {
            meta.group_id = None;
        }
        meta.workspace_id = workspace_id;
        meta.workspace_source = source;
    }

    pub fn is_favorite(&self, session_key: &str) -> bool {
        self.favorites.contains(session_key)
    }

    pub fn toggle_favorite(&mut self, session_key: &str) -> bool {
        if self.favorites.remove(session_key) {
            if let Some(meta) = self.session_meta.get_mut(session_key) {
                meta.starred_group_id = None;
            }
            self.prune_empty_starred_groups();
            false
        } else {
            self.favorites.insert(session_key.to_string());
            true
        }
    }

    pub fn is_pinned(&self, session_key: &str, scope: PinScope) -> bool {
        self.session_meta
            .get(session_key)
            .is_some_and(|m| m.is_pinned_in(scope))
    }

    /// Returns whether the chat is now pinned in `scope`.
    pub fn toggle_pin(&mut self, session_key: &str, scope: PinScope) -> bool {
        // A new `All` pin goes below the existing ones, so live activity never reorders them.
        let next_all_order = self
            .session_meta
            .values()
            .filter_map(|m| m.all_manual_order)
            .max()
            .map_or(0, |order| order.saturating_add(1));
        let meta = self
            .session_meta
            .entry(session_key.to_string())
            .or_default();
        match scope {
            PinScope::Workspace => {
                meta.pinned = !meta.pinned;
                meta.pin_overridden = true;
            }
            PinScope::Starred => {
                meta.starred_pinned = !meta.starred_pinned;
                meta.starred_pin_overridden = true;
            }
            PinScope::All => {
                meta.all_pinned = !meta.all_pinned;
                meta.all_manual_order = meta.all_pinned.then_some(next_all_order);
            }
        }
        meta.is_pinned_in(scope)
    }

    pub fn toggle_session_muted(&mut self, session_key: &str) -> bool {
        let meta = self
            .session_meta
            .entry(session_key.to_string())
            .or_default();
        meta.muted = !meta.muted;
        meta.muted
    }

    pub fn toggle_inbox_excluded(&mut self, session_key: &str) -> bool {
        if self.inbox_excluded.remove(session_key) {
            false
        } else {
            self.inbox_excluded.insert(session_key.to_string());
            true
        }
    }

    pub fn create_group(
        &mut self,
        workspace_id: &str,
        name: &str,
        color: Option<String>,
    ) -> SessionGroup {
        let trimmed = name.trim();
        let clean_name = if trimmed.is_empty() {
            "Group".to_string()
        } else {
            truncate_chars(trimmed, MAX_WORKSPACE_NAME_CHARS)
        };
        let next_pos = self
            .groups
            .iter()
            .filter(|g| g.workspace_id == workspace_id)
            .map(|g| g.position.saturating_add(1))
            .max()
            .unwrap_or(0);
        let id = self.generate_unique_group_id(workspace_id);
        let group = SessionGroup {
            id,
            name: clean_name,
            color,
            collapsed: false,
            workspace_id: workspace_id.to_string(),
            position: next_pos,
        };
        self.groups.push(group.clone());
        group
    }

    fn generate_unique_group_id(&self, workspace_id: &str) -> String {
        let prefix = if workspace_id == STARRED_WORKSPACE_ID {
            "starred-grp"
        } else {
            "grp"
        };
        let mut idx = 1usize;
        loop {
            let candidate = format!("{prefix}-{idx}");
            if !self.groups.iter().any(|g| g.id == candidate) {
                return candidate;
            }
            idx += 1;
        }
    }

    pub fn rename_session_group(
        &mut self,
        group_id: &str,
        new_name: &str,
    ) -> std::result::Result<(), WorkspaceError> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(WorkspaceError::EmptyName);
        }
        let group = self
            .groups
            .iter_mut()
            .find(|group| group.id == group_id)
            .ok_or_else(|| WorkspaceError::NotFound(group_id.to_string()))?;
        group.name = truncate_chars(trimmed, MAX_WORKSPACE_NAME_CHARS);
        Ok(())
    }

    pub fn toggle_group_collapsed(&mut self, group_id: &str) -> Option<bool> {
        let g = self.groups.iter_mut().find(|g| g.id == group_id)?;
        g.collapsed = !g.collapsed;
        Some(g.collapsed)
    }

    pub fn is_smart_section_collapsed(&self, section: SmartSection) -> bool {
        self.smart_section_collapsed
            .get(section.id())
            .copied()
            .unwrap_or_else(|| section.collapsed_by_default())
    }

    /// Returns the new collapse state, or `None` when `section_id` is not a smart section.
    pub fn toggle_smart_section_collapsed(&mut self, section_id: &str) -> Option<bool> {
        let section = SmartSection::from_id(section_id)?;
        let collapsed = !self.is_smart_section_collapsed(section);
        self.smart_section_collapsed
            .insert(section.id().to_string(), collapsed);
        Some(collapsed)
    }

    /// Moves a named section (`group_id`) to the slot of `target_group_id` within the same
    /// workspace scope, normalizing `position` for all groups in that workspace.
    /// Returns whether the order changed.
    pub fn move_session_group_to(&mut self, group_id: &str, target_group_id: &str) -> bool {
        if group_id == target_group_id {
            return false;
        }
        let (Some(source), Some(target)) = (
            self.groups.iter().find(|g| g.id == group_id),
            self.groups.iter().find(|g| g.id == target_group_id),
        ) else {
            return false;
        };
        if source.workspace_id != target.workspace_id {
            return false;
        }
        let workspace_id = source.workspace_id.clone();
        let mut order: Vec<(usize, usize)> = self
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.workspace_id == workspace_id)
            .map(|(idx, g)| (g.position, idx))
            .collect();
        order.sort_unstable();
        let mut order: Vec<usize> = order.into_iter().map(|(_, idx)| idx).collect();
        let find = |id: &str| order.iter().position(|&idx| self.groups[idx].id == id);
        let (Some(from), Some(to)) = (find(group_id), find(target_group_id)) else {
            return false;
        };
        let moved = order.remove(from);
        order.insert(to, moved);
        for (position, idx) in order.into_iter().enumerate() {
            self.groups[idx].position = position;
        }
        true
    }

    /// `Ctrl+G`: collapses or expands the group containing `session_key` inside `workspace_id`.
    /// Returns `None` (no-op) when the session is ungrouped in that scope.
    pub fn toggle_session_group_collapsed(
        &mut self,
        session_key: &str,
        workspace_id: &str,
    ) -> Option<bool> {
        let in_starred = workspace_id == STARRED_WORKSPACE_ID;
        let group_id = self.session_meta.get(session_key).and_then(|m| {
            if in_starred {
                m.starred_group_id.clone()
            } else {
                m.group_id.clone()
            }
        })?;
        if !self
            .groups
            .iter()
            .any(|g| g.id == group_id && g.workspace_id == workspace_id)
        {
            return None;
        }
        self.toggle_group_collapsed(&group_id)
    }

    /// Removes starred groups that have zero favorited members referencing them.
    pub fn prune_empty_starred_groups(&mut self) {
        let active_starred_groups: HashSet<String> = self
            .favorites
            .iter()
            .filter_map(|key| {
                self.session_meta
                    .get(key)
                    .and_then(|m| m.starred_group_id.clone())
            })
            .collect();
        self.groups.retain(|g| {
            g.workspace_id != STARRED_WORKSPACE_ID || active_starred_groups.contains(&g.id)
        });
    }

    /// Removes any group (normal or starred) that has zero referencing sessions.
    pub fn prune_empty_groups(&mut self) {
        let active_normal_groups: HashSet<String> = self
            .session_meta
            .values()
            .filter_map(|m| m.group_id.clone())
            .collect();
        let active_starred_groups: HashSet<String> = self
            .favorites
            .iter()
            .filter_map(|key| {
                self.session_meta
                    .get(key)
                    .and_then(|m| m.starred_group_id.clone())
            })
            .collect();

        self.groups.retain(|g| {
            if g.workspace_id == STARRED_WORKSPACE_ID {
                active_starred_groups.contains(&g.id)
            } else {
                active_normal_groups.contains(&g.id)
            }
        });
    }

    /// Assigns a normal workspace group without toggling existing membership.
    pub fn assign_session_group(&mut self, session_key: &str, group_id: Option<&str>) -> bool {
        let workspace_id = self.effective_workspace_id(session_key);
        if let Some(group_id) = group_id
            && !self
                .groups
                .iter()
                .any(|g| g.id == group_id && g.workspace_id == workspace_id)
        {
            return false;
        }
        let meta = self.session_meta.entry(session_key.to_string()).or_default();
        let previous_group = meta.group_id.clone();
        meta.group_id = group_id.map(str::to_string);
        meta.pinned = false;
        meta.pin_overridden = true;
        meta.manual_order = None;
        // Only prune the group being left; unrelated empty groups remain available.
        if previous_group.as_deref() != group_id {
            self.groups.retain(|g| {
                Some(&g.id) != previous_group.as_ref()
                    || self.session_meta.values().any(|m| m.group_id.as_ref() == Some(&g.id))
            });
        }
        true
    }

    /// Toggles group membership for `session_key` inside `workspace_id`.
    /// If already grouped in this scope, ungroups and prunes empty groups;
    /// otherwise assigns to `preferred_group_id` (if valid in this scope) or creates a new group.
    pub fn toggle_group_for_session(
        &mut self,
        session_key: &str,
        workspace_id: &str,
        preferred_group_id: Option<&str>,
        new_group_name: &str,
    ) -> Option<String> {
        let in_starred = workspace_id == STARRED_WORKSPACE_ID;
        let already_in_group = self.session_meta.get(session_key).and_then(|m| {
            if in_starred {
                m.starred_group_id.clone()
            } else {
                m.group_id.clone()
            }
        });

        if already_in_group.is_some() {
            if let Some(meta) = self.session_meta.get_mut(session_key) {
                if in_starred {
                    meta.starred_group_id = None;
                } else {
                    meta.group_id = None;
                }
            }
            self.prune_empty_groups();
            return None;
        }

        let target_gid = match preferred_group_id {
            Some(gid)
                if self
                    .groups
                    .iter()
                    .any(|g| g.id == gid && g.workspace_id == workspace_id) =>
            {
                gid.to_string()
            }
            _ => self.create_group(workspace_id, new_group_name, None).id,
        };

        let meta = self
            .session_meta
            .entry(session_key.to_string())
            .or_default();
        if in_starred {
            meta.starred_group_id = Some(target_gid.clone());
        } else {
            meta.group_id = Some(target_gid.clone());
        }
        Some(target_gid)
    }

    // =========================================================================
    // Sidebar Two-Tier Auto-Sort, Layout & Manual Reorder
    // =========================================================================

    /// Returns the workspace a session belongs to. An unassigned session lands in the
    /// `General` catch-all bucket (`DEFAULT_WORKSPACE_ID`), never in whatever real
    /// workspace happens to sort first.
    pub fn effective_workspace_id(&self, session_key: &str) -> String {
        if let Some(ws_id) = self
            .session_meta
            .get(session_key)
            .and_then(|m| m.workspace_id.as_deref())
            && self.workspaces.iter().any(|w| w.id == ws_id)
        {
            return ws_id.to_string();
        }
        DEFAULT_WORKSPACE_ID.to_string()
    }

    pub fn workspace_directories(
        &self,
        workspace_id: &str,
        host: &str,
        sessions: &[SessionInput<'_>],
    ) -> Vec<String> {
        let mut directories = Vec::new();
        for input in sessions {
            if input.host != host
                || input.summary.archived
                || input.summary.cwd_exists == Some(false)
            {
                continue;
            }
            let in_workspace = match workspace_id {
                ALL_WORKSPACES_ID => true,
                STARRED_WORKSPACE_ID => self.favorites.contains(&input.key),
                _ => self.effective_workspace_id(&input.key) == workspace_id,
            };
            if !in_workspace {
                continue;
            }
            if let Some(cwd) = input
                .summary
                .cwd
                .as_deref()
                .filter(|cwd| !cwd.trim().is_empty())
            {
                directories.push(cwd.to_string());
            }
        }
        directories.sort();
        directories.dedup();
        directories
    }

    pub fn compute_sidebar_layout(
        &self,
        workspace_id: &str,
        sessions: &[SessionInput<'_>],
        unread_only: bool,
        now_ms: i64,
    ) -> SidebarLayout {
        self.compute_sidebar_layout_with_options(
            workspace_id,
            WorkspaceView::All,
            sessions,
            unread_only,
            None,
            now_ms,
        )
    }

    pub fn compute_sidebar_layout_with_options(
        &self,
        workspace_id: &str,
        workspace_view: WorkspaceView,
        sessions: &[SessionInput<'_>],
        unread_only: bool,
        active_session_key: Option<&str>,
        now_ms: i64,
    ) -> SidebarLayout {
        self.compute_sidebar_layout_in_scope(
            workspace_id,
            workspace_view,
            sessions,
            unread_only,
            active_session_key,
            None,
            true,
            AllSidebarSmartSectionsConfig::default(),
            None,
            now_ms,
        )
    }

    /// Same as [`Self::compute_sidebar_layout_with_options`], but `frozen_order` pins
    /// the ranked order of `Frequent` rows so a click near the bottom of the list
    /// cannot re-sort the row out from under the cursor. Keys that no longer
    /// qualify drop out, and newly qualifying keys append at the end.
    /// `show_groups == false` lists grouped sessions in `recents` without touching the
    /// stored groups. `smart_sections` splits the plain `All` list into synthetic `groups`,
    /// and `pinned_smart_section` holds the active session in the section it was opened from.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_sidebar_layout_in_scope(
        &self,
        workspace_id: &str,
        workspace_view: WorkspaceView,
        sessions: &[SessionInput<'_>],
        unread_only: bool,
        active_session_key: Option<&str>,
        frozen_order: Option<&[String]>,
        show_groups: bool,
        smart_sections: AllSidebarSmartSectionsConfig,
        pinned_smart_section: Option<(&str, SmartSection)>,
        now_ms: i64,
    ) -> SidebarLayout {
        let in_starred = workspace_id == STARRED_WORKSPACE_ID;
        let in_all = workspace_id == ALL_WORKSPACES_ID;
        let pin_scope = PinScope::for_workspace_id(workspace_id);
        let smart_sections_active =
            smart_sections.applies_to(workspace_id, workspace_view, unread_only);

        let ws_name_map: HashMap<&str, &str> = self
            .workspaces
            .iter()
            .map(|w| (w.id.as_str(), w.name.as_str()))
            .collect();

        let valid_group_ids: HashSet<&str> = self
            .groups
            .iter()
            .filter(|g| show_groups && g.workspace_id == workspace_id)
            .map(|g| g.id.as_str())
            .collect();

        struct Candidate {
            orig_pos: usize,
            manual_order: Option<usize>,
            frequent_score: u64,
            smart_section: SmartSection,
            row: SidebarRow,
        }

        let mut grouped_buckets: HashMap<String, Vec<Candidate>> = HashMap::new();
        let mut pinned_candidates: Vec<Candidate> = Vec::new();
        let mut ungrouped_recents: Vec<Candidate> = Vec::new();

        for (orig_pos, input) in sessions.iter().enumerate() {
            let lifecycle = self.session_lifecycle(&input.key, input.summary, now_ms);
            // Keep the open session visible while an unarchive request or workspace wake settles.
            let keep_active = in_all
                && active_session_key == Some(input.key.as_str())
                && lifecycle != SessionLifecycle::Dissolved;
            if lifecycle != SessionLifecycle::Active && !keep_active {
                continue;
            }
            let meta = self.session_meta.get(&input.key);
            let eff_ws = self.effective_workspace_id(&input.key);
            if !keep_active
                && self
                    .workspace_by_id(&eff_ws)
                    .is_some_and(|ws| ws.is_snoozed_at(now_ms))
            {
                continue;
            }

            if in_starred {
                if !self.favorites.contains(&input.key) {
                    continue;
                }
            } else if !in_all && eff_ws != workspace_id {
                continue;
            }

            let effective_input_ms = effective_human_input_ms(
                meta.and_then(|m| m.last_input_ms),
                input.summary.last_human_input_ms,
            );
            let mut score = 0;
            let mut last_frequent_visit_ms = 0;
            match workspace_view {
                WorkspaceView::All => {}
                WorkspaceView::Frequent => {
                    let cutoff = now_ms.saturating_sub(SIDEBAR_FREQUENT_WINDOW_MS);
                    let visits = meta.map(|m| m.frequent_visits_ms.as_slice()).unwrap_or(&[]);
                    last_frequent_visit_ms = visits
                        .iter()
                        .copied()
                        .filter(|&visit| visit >= cutoff)
                        .max()
                        .unwrap_or(0);
                    score = frequent_score(visits, effective_input_ms, now_ms);
                    if score == 0 {
                        continue;
                    }
                }
                WorkspaceView::Favorites => {
                    if !self.favorites.contains(&input.key) {
                        continue;
                    }
                }
                WorkspaceView::Proactive => {
                    if input.summary.active_proactive().is_none() {
                        continue;
                    }
                }
            }

            let unread = self.is_session_unread(&input.key, input.summary);
            if unread_only && !unread && active_session_key != Some(input.key.as_str()) {
                continue;
            }

            let eff_pinned = meta.is_some_and(|m| m.is_pinned_in(pin_scope));
            let raw_group = meta.and_then(|m| {
                if in_starred {
                    m.starred_group_id.as_deref()
                } else {
                    m.group_id.as_deref()
                }
            });
            let eff_group = raw_group
                .filter(|gid| valid_group_ids.contains(gid))
                .map(str::to_string);
            let eff_manual_order = meta.and_then(|m| m.manual_order_in(pin_scope));
            let muted = meta.map(|m| m.muted).unwrap_or(false);
            // Passive visits feed Recents/Frequent, not sidebar activity order, but a message
            // the user typed on another device is real activity everywhere.
            let used_ms = meta
                .and_then(|m| m.last_input_ms)
                .unwrap_or(0)
                .max(effective_input_ms.unwrap_or(0))
                .max(
                    input
                        .summary
                        .last_assistant_ms
                        .unwrap_or(input.summary.updated_at_ms),
                )
                .max(last_frequent_visit_ms);

            let ws_name = ws_name_map
                .get(eff_ws.as_str())
                .copied()
                .unwrap_or(DEFAULT_WORKSPACE_NAME)
                .to_string();

            // A pinned chat never fades, however long it is left alone.
            let idle_sleeping =
                !eff_pinned && self.is_session_idle_sleeping(&input.key, input.summary, now_ms);
            // `unread` already covers chats that are blocked or waiting for permission.
            let natural_section = smart_sections.section_for(
                unread,
                input.summary.active_proactive().is_some(),
                idle_sleeping,
            );
            // A fresh alert still moves a held chat up to `Unread`.
            let smart_section = pinned_smart_section
                .filter(|&(key, pinned)| {
                    key == input.key
                        && active_session_key == Some(key)
                        && natural_section != SmartSection::Unread
                        && smart_sections.shows(pinned)
                })
                .map_or(natural_section, |(_, pinned)| pinned);
            let row = SidebarRow {
                session_key: input.key.clone(),
                session_id: input.summary.id.clone(),
                host: input.host.to_string(),
                agent: input.summary.agent,
                title: self
                    .effective_title(&input.key, &input.summary.title)
                    .to_string(),
                cwd: input.summary.cwd.clone(),
                workspace_id: eff_ws,
                workspace_name: ws_name,
                pinned: eff_pinned,
                favorite: self.favorites.contains(&input.key),
                unread,
                working: input.summary.working || !input.summary.subworkers.is_empty(),
                muted,
                idle_sleeping,
                used_ms,
                group_id: eff_group.clone(),
            };

            let cand = Candidate {
                orig_pos,
                manual_order: eff_manual_order,
                frequent_score: score,
                smart_section,
                row,
            };

            if workspace_view == WorkspaceView::Frequent {
                ungrouped_recents.push(cand);
            } else if eff_pinned {
                pinned_candidates.push(cand);
            } else if in_all {
                ungrouped_recents.push(cand);
            } else if let Some(gid) = eff_group {
                grouped_buckets.entry(gid).or_default().push(cand);
            } else {
                ungrouped_recents.push(cand);
            }
        }

        // Order groups by (position, original index in self.groups)
        let mut scope_groups: Vec<(usize, &SessionGroup)> = self
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.workspace_id == workspace_id)
            .collect();
        scope_groups.sort_by_key(|(idx, g)| (g.position, *idx));

        let mut groups = Vec::new();
        for (_, group) in scope_groups {
            if let Some(mut members) = grouped_buckets.remove(&group.id) {
                if self.auto_sort {
                    members.sort_by(|a, b| {
                        b.row
                            .used_ms
                            .cmp(&a.row.used_ms)
                            .then_with(|| a.orig_pos.cmp(&b.orig_pos))
                    });
                } else {
                    members.sort_by_key(|c| (c.manual_order.unwrap_or(usize::MAX), c.orig_pos));
                }
                let mut group = group.clone();
                group.name = match group.name.trim() {
                    "" => "Group".to_string(),
                    name => name.to_string(),
                };
                groups.push(SidebarGroupView {
                    group,
                    items: members.into_iter().map(|c| c.row).collect(),
                });
            }
        }

        // Pinned tiles preserve their manual order.
        pinned_candidates.sort_by_key(|c| (c.manual_order.unwrap_or(usize::MAX), c.orig_pos));
        let pinned_tiles: Vec<SidebarRow> = pinned_candidates.into_iter().map(|c| c.row).collect();

        // Frequent is ranked independently of workspace pins, groups and manual order.
        if workspace_view == WorkspaceView::Frequent {
            ungrouped_recents.sort_by(|a, b| {
                b.frequent_score
                    .cmp(&a.frequent_score)
                    .then_with(|| b.row.used_ms.cmp(&a.row.used_ms))
                    .then_with(|| a.orig_pos.cmp(&b.orig_pos))
            });
        } else if in_all {
            ungrouped_recents.sort_by(|a, b| {
                b.row
                    .used_ms
                    .cmp(&a.row.used_ms)
                    .then_with(|| a.orig_pos.cmp(&b.orig_pos))
            });
        } else if self.auto_sort {
            ungrouped_recents.sort_by(|a, b| {
                b.row
                    .used_ms
                    .cmp(&a.row.used_ms)
                    .then_with(|| a.orig_pos.cmp(&b.orig_pos))
            });
        } else {
            ungrouped_recents.sort_by_key(|c| (c.manual_order.unwrap_or(usize::MAX), c.orig_pos));
        }
        let mut recents: Vec<SidebarRow> = Vec::new();
        if smart_sections_active {
            for section in SmartSection::DISPLAY_ORDER {
                let items: Vec<SidebarRow> = ungrouped_recents
                    .iter()
                    .filter(|c| c.smart_section == section)
                    .map(|c| c.row.clone())
                    .collect();
                if items.is_empty() {
                    continue;
                }
                groups.push(SidebarGroupView {
                    group: SessionGroup {
                        id: section.id().to_string(),
                        name: section.label().to_string(),
                        color: None,
                        collapsed: self.is_smart_section_collapsed(section),
                        workspace_id: ALL_WORKSPACES_ID.to_string(),
                        position: groups.len(),
                    },
                    items,
                });
            }
        } else {
            recents.extend(ungrouped_recents.into_iter().map(|c| c.row));
        }
        if workspace_view == WorkspaceView::Frequent
            && let Some(frozen) = frozen_order
        {
            recents.sort_by_key(|row| {
                frozen
                    .iter()
                    .position(|key| key == &row.session_key)
                    .unwrap_or(usize::MAX)
            });
        }

        // Match the rendered order: Pinned -> named groups -> Recents.
        let mut flat_display_order = Vec::new();
        for item in &pinned_tiles {
            flat_display_order.push(item.session_key.clone());
        }
        for gv in &groups {
            for item in &gv.items {
                flat_display_order.push(item.session_key.clone());
            }
        }
        for item in &recents {
            flat_display_order.push(item.session_key.clone());
        }

        // Smart section headers already divide `All` below its pins.
        let has_recents_header =
            !smart_sections_active && (!pinned_tiles.is_empty() || (show_groups && !in_all));

        // Ctrl+digits follow visible rows.
        let mut ctrl_digit_order = Vec::new();
        if !self.pinned_section_collapsed {
            for item in &pinned_tiles {
                ctrl_digit_order.push(item.session_key.clone());
            }
        }
        for gv in &groups {
            if !gv.group.collapsed {
                for item in &gv.items {
                    ctrl_digit_order.push(item.session_key.clone());
                }
            }
        }
        if !(self.recents_section_collapsed && has_recents_header) {
            for item in &recents {
                ctrl_digit_order.push(item.session_key.clone());
            }
        }

        SidebarLayout {
            pinned_tiles,
            groups,
            recents,
            flat_display_order,
            ctrl_digit_order,
            has_recents_header,
        }
    }

    /// Materializes the current display order into manual order indices across ALL workspaces
    /// (including `STARRED_WORKSPACE_ID`) and disables `auto_sort`.
    pub fn materialize_display_order(
        &mut self,
        workspace_id: &str,
        sessions: &[SessionInput<'_>],
        show_groups: bool,
        now_ms: i64,
    ) {
        let mut workspace_ids: Vec<String> = self.workspaces.iter().map(|w| w.id.clone()).collect();
        if workspace_id != STARRED_WORKSPACE_ID
            && !workspace_ids.iter().any(|id| id == workspace_id)
        {
            workspace_ids.push(workspace_id.to_string());
        }

        let normal_orders: Vec<Vec<String>> = workspace_ids
            .iter()
            .map(|wid| {
                self.reorder_layout(wid, sessions, show_groups, now_ms)
                    .flat_display_order
            })
            .collect();
        let starred_order = self
            .reorder_layout(STARRED_WORKSPACE_ID, sessions, show_groups, now_ms)
            .flat_display_order;

        for order in normal_orders {
            for (idx, key) in order.into_iter().enumerate() {
                let meta = self.session_meta.entry(key).or_default();
                meta.manual_order = Some(idx);
            }
        }
        for (idx, key) in starred_order.into_iter().enumerate() {
            let meta = self.session_meta.entry(key).or_default();
            meta.starred_manual_order = Some(idx);
        }
        self.auto_sort = false;
    }

    /// The full, unfiltered layout that manual reordering works on.
    fn reorder_layout(
        &self,
        workspace_id: &str,
        sessions: &[SessionInput<'_>],
        show_groups: bool,
        now_ms: i64,
    ) -> SidebarLayout {
        self.compute_sidebar_layout_in_scope(
            workspace_id,
            WorkspaceView::All,
            sessions,
            false,
            None,
            None,
            show_groups,
            AllSidebarSmartSectionsConfig::default(),
            None,
            now_ms,
        )
    }

    /// `Ctrl+Shift+Up/Down`: reorders `session_key` within its strict partition
    /// (same group, Pinned, or Recents). Never crosses boundaries
    /// and never mutates `auto_sort` or `manual_order` on invalid/no-op moves.
    /// In `All` only pins can move, because every other row follows live activity.
    pub fn reorder_session(
        &mut self,
        workspace_id: &str,
        session_key: &str,
        direction: ReorderDirection,
        sessions: &[SessionInput<'_>],
        show_groups: bool,
        now_ms: i64,
    ) -> bool {
        let scope = PinScope::for_workspace_id(workspace_id);
        if scope == PinScope::All && !self.is_pinned(session_key, scope) {
            return false;
        }
        let layout = self.reorder_layout(workspace_id, sessions, show_groups, now_ms);

        let mut partition: Option<Vec<String>> = None;
        for gv in &layout.groups {
            if gv.items.iter().any(|r| r.session_key == session_key) {
                partition = Some(gv.items.iter().map(|r| r.session_key.clone()).collect());
                break;
            }
        }
        if partition.is_none()
            && layout
                .pinned_tiles
                .iter()
                .any(|r| r.session_key == session_key)
        {
            partition = Some(
                layout
                    .pinned_tiles
                    .iter()
                    .map(|r| r.session_key.clone())
                    .collect(),
            );
        }
        if partition.is_none() && layout.recents.iter().any(|r| r.session_key == session_key) {
            partition = Some(
                layout
                    .recents
                    .iter()
                    .map(|r| r.session_key.clone())
                    .collect(),
            );
        }

        let Some(mut keys) = partition else {
            return false;
        };
        let Some(idx) = keys.iter().position(|k| k == session_key) else {
            return false;
        };

        let swap_idx = match direction {
            ReorderDirection::Up => {
                if idx == 0 {
                    return false;
                }
                idx - 1
            }
            ReorderDirection::Down => {
                if idx + 1 >= keys.len() {
                    return false;
                }
                idx + 1
            }
        };

        // `All` pins keep their own order, so named workspaces stay auto-sorted.
        if self.auto_sort && scope != PinScope::All {
            self.materialize_display_order(workspace_id, sessions, show_groups, now_ms);
        }

        keys.swap(idx, swap_idx);
        for (order_idx, key) in keys.into_iter().enumerate() {
            let meta = self.session_meta.entry(key).or_default();
            meta.set_manual_order_in(scope, order_idx);
        }
        true
    }

    // =========================================================================
    // Frequent Visits, Recent Views, Waiting/Undo, Read/Unread & Inbox Engine
    // =========================================================================

    /// Every split the user has on, in the unified order. Never empty: a store with
    /// nothing on (only reachable through old or synced settings) falls back to `All`.
    pub fn visible_inbox_splits(&self, now_ms: i64) -> Vec<InboxSplit> {
        let splits: Vec<InboxSplit> = self
            .ordered_workspace_entries(now_ms, false)
            .iter()
            .map(OrderedWorkspaceEntry::inbox_split)
            .collect();
        if splits.is_empty() {
            vec![InboxSplit::All]
        } else {
            splits
        }
    }

    pub fn lifecycle_inbox_splits(
        &self,
        lifecycle: SessionLifecycle,
        now_ms: i64,
    ) -> Vec<InboxSplit> {
        let mut splits = self.visible_inbox_splits(now_ms);
        if lifecycle == SessionLifecycle::Dissolved {
            let mut hidden: Vec<_> = self
                .workspaces
                .iter()
                .filter(|w| w.archived || w.is_snoozed_at(now_ms))
                .collect();
            hidden.sort_by_key(|w| w.position);
            splits.extend(
                hidden
                    .into_iter()
                    .map(|w| InboxSplit::Workspace(w.id.clone())),
            );
        }
        splits
    }

    /// Inbox split bar set: every split with `>= 1` session in the current Inbox query, plus
    /// `All` while it is on, so the Inbox keeps a live tab at `0` total sessions. With `All`
    /// off and every split empty, the first split the user has on stays instead.
    ///
    /// This hides `0`-count splits (`Frequent 0`, `★ Favorites 0`, empty custom workspaces)
    /// from the Inbox split bar and from `Tab` / `Shift+Tab` cycling. `visible_inbox_splits`
    /// and `visible_workspaces` stay unfiltered so the Sidebar workspace switcher and
    /// Settings -> Workspaces keep listing empty workspaces for management.
    pub fn inbox_splits_with_sessions(
        &self,
        sessions: &[SessionInput<'_>],
        unread_only: bool,
        filter_query: &str,
        now_ms: i64,
    ) -> Vec<InboxSplit> {
        let visible = self.visible_inbox_splits(now_ms);
        let splits: Vec<InboxSplit> = visible
            .iter()
            .filter(|split| {
                **split == InboxSplit::All
                    || !self
                        .query_inbox(split, sessions, unread_only, filter_query, now_ms)
                        .is_empty()
            })
            .cloned()
            .collect();
        if splits.is_empty() {
            visible.into_iter().take(1).collect()
        } else {
            splits
        }
    }

    pub fn record_frequent_visit(&mut self, session_key: &str, visit_ms: i64) {
        let meta = self
            .session_meta
            .entry(session_key.to_string())
            .or_default();
        let cutoff = visit_ms.saturating_sub(SIDEBAR_FREQUENT_WINDOW_MS);
        meta.frequent_visits_ms.retain(|&t| t >= cutoff);
        if meta.frequent_visits_ms.contains(&visit_ms) {
            return;
        }
        if meta.frequent_visits_ms.len() >= FREQUENT_MAX_VISITS {
            meta.frequent_visits_ms.sort_unstable();
            if visit_ms <= meta.frequent_visits_ms[0] {
                return;
            }
            meta.frequent_visits_ms.remove(0);
        }
        meta.frequent_visits_ms.push(visit_ms);
        meta.frequent_visits_ms.sort_unstable();
        meta.last_used_ms = meta.last_used_ms.max(visit_ms);
    }

    pub fn record_session_input(&mut self, session_key: &str, now_ms: i64) {
        self.move_to_inbox(session_key);
        self.record_frequent_visit(session_key, now_ms);
        let meta = self
            .session_meta
            .entry(session_key.to_string())
            .or_default();
        meta.last_input_ms = Some(meta.last_input_ms.unwrap_or(i64::MIN).max(now_ms));
        meta.last_used_ms = meta.last_used_ms.max(now_ms);
    }

    /// Moves `session_key` to the top of Ctrl+K's recents and leaves `Frequent` alone,
    /// for callers that cannot yet tell a real visit from a pass-through.
    pub fn record_recent_view_only(&mut self, session_key: &str, now_ms: i64) {
        self.recent_views.retain(|e| e.session_key != session_key);
        self.recent_views.insert(
            0,
            RecentViewEntry {
                session_key: session_key.to_string(),
                viewed_at_ms: now_ms,
            },
        );
        if self.recent_views.len() > MAX_RECENT_VIEWS {
            self.recent_views.truncate(MAX_RECENT_VIEWS);
        }
    }

    pub fn record_session_view(&mut self, session_key: &str, now_ms: i64) {
        self.record_recent_view_only(session_key, now_ms);
        self.record_frequent_visit(session_key, now_ms);
    }

    pub fn is_session_unread(&self, session_key: &str, summary: &SessionSummary) -> bool {
        if summary.blocked_reason.is_some() || summary.waiting_for_permission {
            return true;
        }
        if summary.escalation == Some(EscalationSignal::Silent) {
            return false;
        }
        if summary.agent == AgentKind::Shell {
            return self
                .unread_boundaries
                .get(session_key)
                .and_then(|b| b.manual_unread)
                .unwrap_or(false);
        }
        let attention = summary.escalation == Some(EscalationSignal::Notify)
            || (summary.last_turn_origin == TurnOrigin::Human && summary.needs_attention);
        if let Some(boundary) = self.unread_boundaries.get(session_key) {
            let has_new_id = summary.last_assistant_id.is_some()
                && summary.last_assistant_id != boundary.last_read_assistant_id;
            let has_new_ms = summary
                .last_assistant_ms
                .is_some_and(|at| at > boundary.last_read_ms)
                || (summary.last_assistant_id.is_none()
                    && summary.last_assistant_ms.is_none()
                    && !summary.working
                    && summary.updated_at_ms > boundary.last_read_ms);
            let has_new = attention && (has_new_id || has_new_ms);
            if has_new {
                return true;
            }
            if let Some(manual) = boundary.manual_unread {
                return manual;
            }
            false
        } else {
            attention
        }
    }

    /// Whether a chat is read, quiet and untouched for [`IDLE_SESSION_CUTOFF_MS`]. Opening it,
    /// messaging it or a new reply wakes it.
    pub fn is_session_idle_sleeping(
        &self,
        session_key: &str,
        summary: &SessionSummary,
        now_ms: i64,
    ) -> bool {
        if summary.working
            || !summary.subworkers.is_empty()
            || summary.waiting_for_permission
            || summary.blocked_reason.is_some()
            || self.is_session_unread(session_key, summary)
        {
            return false;
        }
        let last_used_ms = self
            .session_meta
            .get(session_key)
            .map(|meta| meta.last_used_ms)
            .filter(|&at| at > 0);
        let latest_ms = [
            summary.last_assistant_ms,
            summary.last_human_input_ms,
            last_used_ms,
        ]
        .into_iter()
        .flatten()
        .fold(summary.updated_at_ms, i64::max);
        now_ms.saturating_sub(latest_ms) >= IDLE_SESSION_CUTOFF_MS
    }

    pub fn mark_session_read(&mut self, session_key: &str, summary: &SessionSummary) {
        let read_ms = summary
            .last_assistant_ms
            .unwrap_or(summary.updated_at_ms)
            .max(summary.updated_at_ms);
        self.unread_boundaries.insert(
            session_key.to_string(),
            UnreadBoundary {
                last_read_assistant_id: summary.last_assistant_id.clone(),
                last_read_ms: read_ms,
                manual_unread: Some(false),
            },
        );
    }

    /// Treats a chat this account never opened as read up to its current tip. Returns `false`
    /// when a boundary already exists or the chat waits on the user.
    pub fn seed_unseen_session_read_if_missing(
        &mut self,
        session_key: &str,
        summary: &SessionSummary,
    ) -> bool {
        if self.unread_boundaries.contains_key(session_key)
            || summary.blocked_reason.is_some()
            || summary.waiting_for_permission
        {
            return false;
        }
        self.unread_boundaries.insert(
            session_key.to_string(),
            UnreadBoundary {
                last_read_assistant_id: summary.last_assistant_id.clone(),
                last_read_ms: summary
                    .last_assistant_ms
                    .unwrap_or(summary.updated_at_ms)
                    .max(summary.updated_at_ms),
                manual_unread: None,
            },
        );
        true
    }

    /// Clears the false unread dots of old chats on the first non-empty session list `host`
    /// ever sends. Later lists change nothing, so chats that appear afterwards stay unread.
    pub fn seed_host_history_read(&mut self, host: &str, sessions: &[SessionSummary]) {
        if sessions.is_empty() || !self.unread_seeded_hosts.insert(host.to_string()) {
            return;
        }
        for session in sessions {
            let key = canonical_session_key(host, session.agent, &session.id);
            // A working chat can finish without a newer reply id, so a seed would hide that.
            if !session.working && self.is_session_unread(&key, session) {
                self.seed_unseen_session_read_if_missing(&key, session);
            }
        }
    }

    pub fn mark_session_unread(&mut self, session_key: &str) {
        let entry = self
            .unread_boundaries
            .entry(session_key.to_string())
            .or_default();
        entry.manual_unread = Some(true);
        self.waiting_sessions.remove(session_key);
    }

    pub fn toggle_session_unread(&mut self, session_key: &str, summary: &SessionSummary) -> bool {
        if self.is_session_unread(session_key, summary) {
            self.mark_session_read(session_key, summary);
            false
        } else {
            self.mark_session_unread(session_key);
            true
        }
    }

    /// Legacy convenience helper for archiving `session_key` to Waiting without a full
    /// `SessionSummary`. UI callers should prefer [`Self::archive_to_waiting_session`] so the
    /// exact unread snapshot is recorded.
    pub fn archive_to_waiting(
        &mut self,
        session_key: &str,
        now_ms: i64,
        last_activity_ms: i64,
        last_assistant_id: Option<String>,
    ) {
        let was_known_read = self.unread_boundaries.get(session_key).is_some_and(|b| {
            b.manual_unread == Some(false)
                && b.last_read_ms >= last_activity_ms
                && (last_assistant_id.is_none() || b.last_read_assistant_id == last_assistant_id)
        });
        self.archive_to_waiting_inner(
            session_key,
            now_ms,
            last_activity_ms,
            last_assistant_id,
            !was_known_read,
            false,
            false,
        );
    }

    /// Archives `session_key` to Waiting (Done) using the exact unread state and activity
    /// timestamp from `summary`, and stamps a read boundary at that moment so the `New`
    /// divider points at whatever arrives after Done once the chat wakes up.
    pub fn archive_to_waiting_session(
        &mut self,
        session_key: &str,
        now_ms: i64,
        summary: &SessionSummary,
    ) {
        let last_activity_ms = summary
            .last_assistant_ms
            .unwrap_or(summary.updated_at_ms)
            .max(summary.updated_at_ms);
        let was_unread = self.is_session_unread(session_key, summary);
        let previous_boundary = self
            .unread_boundaries
            .get(session_key)
            .cloned()
            .unwrap_or_default();
        self.archive_to_waiting_inner(
            session_key,
            now_ms,
            last_activity_ms,
            summary.last_assistant_id.clone(),
            was_unread,
            !summary.needs_attention,
            summary.waiting_for_permission,
        );
        self.mark_session_read(session_key, summary);
        if let Some(item) = self.waiting_undo_stack.last_mut() {
            item.previous_boundary = Some(previous_boundary);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn archive_to_waiting_inner(
        &mut self,
        session_key: &str,
        now_ms: i64,
        last_activity_ms: i64,
        last_assistant_id: Option<String>,
        was_unread: bool,
        quiet_at_archive: bool,
        approval_at_archive: bool,
    ) {
        self.move_to_inbox(session_key);
        let entry = WaitingEntry {
            archived_at_ms: now_ms,
            last_activity_ms,
            last_assistant_id,
            was_unread,
            quiet_at_archive,
            approval_at_archive,
        };
        self.waiting_sessions
            .insert(session_key.to_string(), entry.clone());
        self.waiting_undo_stack.push(WaitingUndoItem {
            session_key: session_key.to_string(),
            entry,
            previous_boundary: None,
        });
        if self.waiting_undo_stack.len() > MAX_WAITING_UNDO {
            let excess = self.waiting_undo_stack.len() - MAX_WAITING_UNDO;
            self.waiting_undo_stack.drain(0..excess);
        }
    }

    pub fn undo_last_waiting(&mut self) -> Option<String> {
        while let Some(item) = self.waiting_undo_stack.pop() {
            if self.waiting_sessions.remove(&item.session_key).is_some() {
                if let Some(boundary) = item.previous_boundary {
                    self.unread_boundaries
                        .insert(item.session_key.clone(), boundary);
                }
                return Some(item.session_key);
            }
        }
        None
    }

    pub fn auto_unarchive_waiting_if_active(
        &mut self,
        session_key: &str,
        summary: &SessionSummary,
    ) -> bool {
        if (summary.archived && summary.archive_kill_process)
            || self
                .session_meta
                .get(session_key)
                .is_some_and(|m| m.dissolved_at_ms.is_some())
        {
            return false;
        }
        let hibernating = self.is_hibernating(session_key);
        let entry = if hibernating {
            let meta = &self.session_meta[session_key];
            if !meta.hibernate_wake_on_reply {
                return false;
            }
            meta.hibernate_reply_boundary.as_ref()
        } else {
            self.waiting_sessions.get(session_key)
        };
        let Some(entry) = entry else {
            if hibernating {
                if let Some(meta) = self.session_meta.get_mut(session_key) {
                    meta.hibernate_reply_boundary = Some(hibernate_boundary(summary));
                }
            } else if summary.archived {
                // Server-side archive: record the Done snapshot without touching read state.
                let last_activity_ms = summary
                    .last_assistant_ms
                    .unwrap_or(summary.updated_at_ms)
                    .max(summary.updated_at_ms);
                let was_unread = self.is_session_unread(session_key, summary);
                self.archive_to_waiting_inner(
                    session_key,
                    now_unix_ms(),
                    last_activity_ms,
                    summary.last_assistant_id.clone(),
                    was_unread,
                    !summary.needs_attention,
                    summary.waiting_for_permission,
                );
                if summary.blocked_reason.is_some() || summary.waiting_for_permission {
                    self.move_to_inbox(session_key);
                    return true;
                }
            }
            return false;
        };
        let needs_approval = summary.blocked_reason.is_some() || summary.waiting_for_permission;
        let newer_assistant = summary.last_assistant_id.is_some()
            && summary.last_assistant_id != entry.last_assistant_id;
        let newer_reply = summary
            .last_assistant_ms
            .is_some_and(|at| at > entry.last_activity_ms);
        let became_unread = (!entry.was_unread && self.is_session_unread(session_key, summary))
            || (entry.quiet_at_archive && summary.needs_attention);
        let reply_can_wake = match summary.escalation {
            Some(EscalationSignal::Silent) => false,
            Some(EscalationSignal::Notify) => true,
            None => summary.last_turn_origin == TurnOrigin::Human,
        };
        if needs_approval || (reply_can_wake && (newer_reply || newer_assistant || became_unread)) {
            self.move_to_inbox(session_key);
            if hibernating {
                // A hibernated workspace would keep the woken chat out of sight.
                let workspace_id = self.effective_workspace_id(session_key);
                self.wake_workspace(&workspace_id);
            }
            return true;
        }
        false
    }

    pub fn inbox_unread_count(&self, sessions: &[SessionInput<'_>]) -> usize {
        sessions
            .iter()
            .filter(|input| {
                if input.summary.archived
                    || self.inbox_excluded.contains(&input.key)
                    || self.waiting_sessions.contains_key(&input.key)
                {
                    return false;
                }
                let muted = self
                    .session_meta
                    .get(&input.key)
                    .map(|m| m.muted)
                    .unwrap_or(false);
                if muted {
                    return false;
                }
                let eff_ws_id = self.effective_workspace_id(&input.key);
                if let Some(ws) = self.workspace_by_id(&eff_ws_id)
                    && (ws.archived || ws.snoozed || ws.snoozed_until_ms.is_some())
                {
                    return false;
                }
                self.is_session_unread(&input.key, input.summary)
            })
            .count()
    }

    /// Time-aware unread badge count matching `query_inbox`'s snoozed/archived workspace filtering.
    pub fn inbox_unread_count_at(&self, sessions: &[SessionInput<'_>], now_ms: i64) -> usize {
        sessions
            .iter()
            .filter(|input| {
                if self.session_lifecycle(&input.key, input.summary, now_ms)
                    != SessionLifecycle::Active
                {
                    return false;
                }
                if input.summary.archived
                    || self.inbox_excluded.contains(&input.key)
                    || self.waiting_sessions.contains_key(&input.key)
                    || self.session_meta.get(&input.key).is_some_and(|m| m.muted)
                {
                    return false;
                }
                let workspace_id = self.effective_workspace_id(&input.key);
                if self
                    .workspace_by_id(&workspace_id)
                    .is_some_and(|ws| ws.archived || ws.is_snoozed_at(now_ms))
                {
                    return false;
                }
                self.is_session_unread(&input.key, input.summary)
            })
            .count()
    }

    pub fn query_inbox(
        &self,
        split: &InboxSplit,
        sessions: &[SessionInput<'_>],
        unread_only: bool,
        filter_query: &str,
        now_ms: i64,
    ) -> Vec<InboxRow> {
        self.query_lifecycle(
            SessionLifecycle::Active,
            split,
            sessions,
            unread_only,
            filter_query,
            now_ms,
        )
    }

    pub fn query_lifecycle(
        &self,
        lifecycle: SessionLifecycle,
        split: &InboxSplit,
        sessions: &[SessionInput<'_>],
        unread_only: bool,
        filter_query: &str,
        now_ms: i64,
    ) -> Vec<InboxRow> {
        let query_lower = filter_query.trim().to_lowercase();
        // Multi-word matching: every whitespace-separated token must appear somewhere in the
        // session's searchable text, so `multi rust` matches `Multi Bot Rust`.
        let query_tokens: Vec<&str> = query_lower.split_whitespace().collect();
        let mut ordered_ws: Vec<(usize, &Workspace)> = self.workspaces.iter().enumerate().collect();
        ordered_ws.sort_by_key(|(idx, w)| (w.position, *idx));
        let ws_lookup: HashMap<&str, (usize, &Workspace)> = ordered_ws
            .into_iter()
            .enumerate()
            .map(|(rank, (_, w))| (w.id.as_str(), (rank, w)))
            .collect();
        let recent_view_map: HashMap<&str, i64> = self
            .recent_views
            .iter()
            .map(|r| (r.session_key.as_str(), r.viewed_at_ms))
            .collect();

        let mut rows = Vec::new();

        for input in sessions {
            let meta = self.session_meta.get(&input.key);
            if self.session_lifecycle(&input.key, input.summary, now_ms) != lifecycle {
                continue;
            }
            if lifecycle == SessionLifecycle::Active
                && (self.inbox_excluded.contains(&input.key) || meta.is_some_and(|m| m.muted))
            {
                continue;
            }

            let eff_ws_id = self.effective_workspace_id(&input.key);
            let (ws_pos, ws_name) = match ws_lookup.get(eff_ws_id.as_str()) {
                Some((rank, ws)) => {
                    // Hibernated chats stay listed while their workspace hibernates too.
                    let hidden = ws.archived
                        || (lifecycle != SessionLifecycle::Hibernated && ws.is_snoozed_at(now_ms));
                    if lifecycle != SessionLifecycle::Dissolved && hidden {
                        continue;
                    }
                    (*rank, ws.name.clone())
                }
                None => (0, DEFAULT_WORKSPACE_NAME.to_string()),
            };

            let visits = meta.map(|m| m.frequent_visits_ms.as_slice()).unwrap_or(&[]);
            let effective_input = effective_human_input_ms(
                meta.and_then(|m| m.last_input_ms),
                input.summary.last_human_input_ms,
            );

            let matches_split = match split {
                InboxSplit::Frequent => qualifies_for_frequent(visits, effective_input, now_ms),
                InboxSplit::All => true,
                InboxSplit::Favorites => self.favorites.contains(&input.key),
                InboxSplit::Proactive => input.summary.active_proactive().is_some(),
                InboxSplit::Workspace(wid) => eff_ws_id == *wid,
            };
            if !matches_split {
                continue;
            }

            let unread = self.is_session_unread(&input.key, input.summary);
            if unread_only && !unread {
                continue;
            }

            let title = self
                .effective_title(&input.key, &input.summary.title)
                .to_string();
            let preview = input.summary.last_assistant_preview.clone();

            if !query_tokens.is_empty() {
                let haystack = format!(
                    "{}\n{}\n{}\n{}\n{}\n{}\n{}",
                    title.to_lowercase(),
                    input
                        .summary
                        .cwd
                        .as_deref()
                        .unwrap_or_default()
                        .to_lowercase(),
                    preview.as_deref().unwrap_or_default().to_lowercase(),
                    ws_name.to_lowercase(),
                    input.host.to_lowercase(),
                    input.summary.agent.label().to_lowercase(),
                    input.summary.id.to_lowercase(),
                );
                if !query_tokens.iter().all(|token| haystack.contains(token)) {
                    continue;
                }
            }

            let last_activity_ms = input
                .summary
                .last_assistant_ms
                .unwrap_or(input.summary.updated_at_ms);
            let last_visit_ms = recent_view_map
                .get(input.key.as_str())
                .copied()
                .unwrap_or(0)
                .max(meta.map(|m| m.last_used_ms).unwrap_or(0))
                .max(effective_input.unwrap_or(0))
                .max(visits.iter().copied().max().unwrap_or(0));
            // A woken chat sorts as if it had activity at its wake time, so newer
            // activity anywhere else moves above it.
            let wake_ms = meta
                .and_then(|m| m.remind_at_ms.filter(|&at| at <= now_ms).or(m.woke_at_ms))
                .unwrap_or(0);
            let sort_ms = last_activity_ms.max(last_visit_ms).max(wake_ms);
            let frequent_key_ms = frequent_order_key(visits, effective_input).max(last_visit_ms);
            // Only the `Frequent` split ranks on frecency, so the other splits skip the scan.
            let frequent_score = if *split == InboxSplit::Frequent {
                frequent_score(visits, effective_input, now_ms)
            } else {
                0
            };

            rows.push(InboxRow {
                reminder_note: meta.and_then(|m| m.reminder_note.clone()),
                session_key: input.key.clone(),
                session_id: input.summary.id.clone(),
                host: input.host.to_string(),
                agent: input.summary.agent,
                title,
                cwd: input.summary.cwd.clone(),
                preview,
                workspace_id: eff_ws_id,
                workspace_name: ws_name,
                workspace_position: ws_pos,
                needs_you: session_needs_you(input.summary, unread),
                unread,
                working: input.summary.working || !input.summary.subworkers.is_empty(),
                subworker_count: input.summary.subworkers.len(),
                proactive: input.summary.active_proactive().cloned(),
                waiting_for_permission: input.summary.waiting_for_permission,
                favorite: self.favorites.contains(&input.key),
                last_activity_ms,
                last_visit_ms,
                sort_ms,
                frequent_key_ms,
                frequent_score,
            });
        }

        let is_frequent = *split == InboxSplit::Frequent;
        rows.sort_by(|a, b| {
            let primary = if is_frequent {
                b.frequent_score
                    .cmp(&a.frequent_score)
                    .then_with(|| b.frequent_key_ms.cmp(&a.frequent_key_ms))
            } else {
                b.sort_ms.cmp(&a.sort_ms)
            };
            primary
                .then_with(|| b.unread.cmp(&a.unread))
                .then_with(|| b.working.cmp(&a.working))
                .then_with(|| b.last_activity_ms.cmp(&a.last_activity_ms))
                .then_with(|| a.workspace_position.cmp(&b.workspace_position))
                .then_with(|| a.session_key.cmp(&b.session_key))
        });

        rows
    }
}

// =============================================================================
// Ranked Ctrl+K Command Palette Engine & PaletteStats
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaletteCategory {
    Sessions,
    WorkspacesAndWindows,
    SidebarAndTabs,
    LookAndSettings,
    DebugAndRepair,
    Browser,
    AccountAndUsage,
    ChatView,
}

impl PaletteCategory {
    pub const ALL: [PaletteCategory; 8] = [
        PaletteCategory::Sessions,
        PaletteCategory::WorkspacesAndWindows,
        PaletteCategory::SidebarAndTabs,
        PaletteCategory::LookAndSettings,
        PaletteCategory::DebugAndRepair,
        PaletteCategory::Browser,
        PaletteCategory::AccountAndUsage,
        PaletteCategory::ChatView,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::WorkspacesAndWindows => "Workspaces and windows",
            Self::SidebarAndTabs => "Sidebar and tabs",
            Self::LookAndSettings => "Look and settings",
            Self::DebugAndRepair => "Debug and repair",
            Self::Browser => "Browser",
            Self::AccountAndUsage => "Account and usage",
            Self::ChatView => "Chat View",
        }
    }

    pub fn from_label(label: &str) -> Self {
        match label.trim().to_ascii_lowercase().as_str() {
            "sessions" => Self::Sessions,
            "workspaces and windows" | "workspaces" => Self::WorkspacesAndWindows,
            "sidebar and tabs" | "sidebar" => Self::SidebarAndTabs,
            "look and settings" | "settings" | "updates" | "update" => Self::LookAndSettings,
            "debug and repair" | "debug" => Self::DebugAndRepair,
            "browser" => Self::Browser,
            "account and usage" | "account" => Self::AccountAndUsage,
            "chat view" | "chat" => Self::ChatView,
            _ => Self::LookAndSettings,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PaletteUsage {
    pub count: u32,
    pub last_used_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PaletteStats {
    #[serde(default)]
    pub usage: HashMap<String, PaletteUsage>,
}

impl PaletteStats {
    pub fn load_from(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read palette stats {}", path.display()))?;
        let parsed: Self = serde_json::from_str(&text)
            .with_context(|| format!("parse palette stats {}", path.display()))?;
        Ok(parsed)
    }

    pub fn load_or_default(path: &Path) -> Self {
        Self::load_from(path).unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::load_or_default(&MultibotSettings::palette_stats_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        atomic_write_json(path, self)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&MultibotSettings::palette_stats_path())
    }

    pub fn record_command_use(&mut self, id: &str, now_ms: i64) {
        let entry = self.usage.entry(id.to_string()).or_default();
        entry.count = entry.count.saturating_add(1);
        entry.last_used_ms = entry.last_used_ms.max(now_ms);
    }

    pub fn usage_for(&self, id: &str) -> PaletteUsage {
        self.usage.get(id).copied().unwrap_or_default()
    }
}

/// Unicode-safe 4-level text match rank:
/// `4` exact, `3` prefix, `2` word-boundary prefix, `1` substring, `0` no match.
pub fn palette_text_match_rank(text: &str, query: &str) -> u8 {
    let q_trimmed = query.trim();
    if q_trimmed.is_empty() {
        return 0;
    }
    let t_chars: Vec<char> = text.to_lowercase().chars().collect();
    let q_chars: Vec<char> = q_trimmed.to_lowercase().chars().collect();
    if q_chars.is_empty() || t_chars.len() < q_chars.len() {
        return 0;
    }
    if t_chars == q_chars {
        return 4;
    }
    if t_chars.starts_with(&q_chars) {
        return 3;
    }
    for i in 0..=(t_chars.len() - q_chars.len()) {
        if !t_chars[i].is_whitespace()
            && (i == 0 || !t_chars[i - 1].is_alphanumeric())
            && t_chars[i..].starts_with(&q_chars)
        {
            return 2;
        }
    }
    if t_chars
        .windows(q_chars.len())
        .any(|w| w == q_chars.as_slice())
    {
        return 1;
    }
    0
}

/// Recency-banded frecency score:
/// `<1h` = 96, `<24h` = 80, `<7d` = 64, `<30d` = 48, `<90d` = 32, older = 0,
/// plus `min(15, floor(log2(count)))`. Step 16 > 15 guarantees lifetime count never beats recency band.
pub fn palette_frecency_at(usage: PaletteUsage, now_ms: i64) -> u16 {
    if usage.count == 0 || usage.last_used_ms <= 0 {
        return 0;
    }
    const HOUR_MS: u64 = 3_600_000;
    const DAY_MS: u64 = 24 * HOUR_MS;
    let age_ms = now_ms.saturating_sub(usage.last_used_ms).max(0) as u64;
    let recency: u16 = if age_ms < HOUR_MS {
        96
    } else if age_ms < DAY_MS {
        80
    } else if age_ms < 7 * DAY_MS {
        64
    } else if age_ms < 30 * DAY_MS {
        48
    } else if age_ms < 90 * DAY_MS {
        32
    } else {
        0
    };
    let freq = (usage.count.ilog2() as u16).min(15);
    recency + freq
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCommandSpec {
    pub id: String,
    pub label: String,
    pub chord: String,
    pub category: PaletteCategory,
    pub destructive: bool,
    pub aliases: Vec<String>,
    pub tab_context: bool,
    pub global: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PaletteMode {
    #[default]
    Global,
    Workspaces,
    TabContext {
        target_session_key: String,
    },
}

impl PaletteMode {
    pub fn target_session_key(&self) -> Option<&str> {
        match self {
            Self::TabContext { target_session_key } => Some(target_session_key),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteRow {
    Header(String),
    Session {
        session_key: String,
        title: String,
        agent: AgentKind,
        cwd: Option<String>,
        workspace_name: String,
        match_rank: u8,
        frecency: u16,
    },
    Command {
        id: String,
        label: String,
        chord: String,
        category: PaletteCategory,
        destructive: bool,
        match_rank: u8,
        frecency: u16,
    },
    Workspace {
        workspace_id: String,
        view: WorkspaceView,
        name: String,
        archived: bool,
        match_rank: u8,
    },
}

fn is_del_session_query(q_lower: &str) -> bool {
    q_lower.chars().count() >= 3 && "delete session".starts_with(q_lower)
}

fn is_delete_session_command(cmd: &PaletteCommandSpec) -> bool {
    cmd.id == "session.delete"
        || cmd.id == "pal-cmd-delete-session"
        || cmd.label.eq_ignore_ascii_case("Delete session")
}

fn cwd_leaf(cwd: Option<&str>) -> &str {
    let Some(path) = cwd else {
        return "";
    };
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

#[allow(clippy::too_many_arguments)]
pub fn rank_palette(
    store: &WorkspaceStore,
    stats: &PaletteStats,
    sessions: &[SessionInput<'_>],
    commands: &[PaletteCommandSpec],
    query: &str,
    mode: &PaletteMode,
    current_session_key: Option<&str>,
    previous_session_key: Option<&str>,
    now_ms: i64,
) -> Vec<PaletteRow> {
    let q_trimmed = query.trim();
    let q_lower = q_trimmed.to_lowercase();
    let del_query = is_del_session_query(&q_lower);

    match mode {
        PaletteMode::Workspaces => {
            let entries = store.ordered_workspace_entries(now_ms, false);
            let mut rows: Vec<_> = entries
                .iter()
                .filter_map(|entry| {
                    let (id, view) = entry.sidebar_target();
                    let match_rank = palette_text_match_rank(&entry.name, q_trimmed);
                    (q_trimmed.is_empty() || match_rank > 0).then(|| PaletteRow::Workspace {
                        workspace_id: id.to_string(),
                        view,
                        name: entry.name.clone(),
                        archived: false,
                        match_rank,
                    })
                })
                .collect();
            if !q_trimmed.is_empty() {
                rows.sort_by_key(|row| match row {
                    PaletteRow::Workspace { match_rank, .. } => std::cmp::Reverse(*match_rank),
                    _ => unreachable!(),
                });
            }
            rows
        }
        PaletteMode::TabContext { .. } => {
            let mut entries: Vec<(&PaletteCommandSpec, u8, u16, PaletteUsage, bool)> = commands
                .iter()
                .filter(|c| c.tab_context)
                .filter_map(|c| {
                    let usage = stats.usage_for(&c.id);
                    let frecency = palette_frecency_at(usage, now_ms);
                    let boost = del_query && is_delete_session_command(c);
                    if q_trimmed.is_empty() {
                        Some((c, 0, frecency, usage, boost))
                    } else {
                        let mut rank = palette_text_match_rank(&c.label, q_trimmed);
                        for alias in &c.aliases {
                            rank = rank.max(palette_text_match_rank(alias, q_trimmed));
                        }
                        if rank > 0 {
                            Some((c, rank, frecency, usage, boost))
                        } else {
                            None
                        }
                    }
                })
                .collect();

            if q_trimmed.is_empty() {
                entries.sort_by(|a, b| {
                    a.0.destructive
                        .cmp(&b.0.destructive)
                        .then_with(|| b.3.count.cmp(&a.3.count))
                        .then_with(|| b.3.last_used_ms.cmp(&a.3.last_used_ms))
                        .then_with(|| a.0.label.to_lowercase().cmp(&b.0.label.to_lowercase()))
                });
            } else {
                entries.sort_by(|a, b| {
                    b.1.cmp(&a.1)
                        .then_with(|| b.4.cmp(&a.4))
                        .then_with(|| b.2.cmp(&a.2))
                        .then_with(|| b.3.last_used_ms.cmp(&a.3.last_used_ms))
                        .then_with(|| a.0.destructive.cmp(&b.0.destructive))
                        .then_with(|| a.0.label.to_lowercase().cmp(&b.0.label.to_lowercase()))
                });
            }

            entries
                .into_iter()
                .map(|(c, match_rank, frecency, _, _)| PaletteRow::Command {
                    id: c.id.clone(),
                    label: c.label.clone(),
                    chord: c.chord.clone(),
                    category: c.category,
                    destructive: c.destructive,
                    match_rank,
                    frecency,
                })
                .collect()
        }
        PaletteMode::Global if q_trimmed.is_empty() => {
            let mut out = Vec::new();
            let session_map: HashMap<&str, &SessionInput<'_>> =
                sessions.iter().map(|s| (s.key.as_str(), s)).collect();

            let is_session_eligible = |key: &str| -> Option<(&SessionInput<'_>, String)> {
                if current_session_key == Some(key) {
                    return None;
                }
                let input = *session_map.get(key)?;
                let ws_name = store.recent_session_workspace_name(key, input.summary, now_ms)?;
                Some((input, ws_name))
            };

            // 1. Recent sessions (max 5, leading with previous_session_key if eligible)
            let mut recent_keys: Vec<String> = Vec::new();
            if let Some(prev) = previous_session_key
                && is_session_eligible(prev).is_some()
            {
                recent_keys.push(prev.to_string());
            }

            let mut ordered_views = store.recent_views.clone();
            ordered_views.sort_by_key(|a| std::cmp::Reverse(a.viewed_at_ms));
            for rv in ordered_views {
                if recent_keys.len() >= MAX_PALETTE_RECENT_SESSIONS {
                    break;
                }
                if !recent_keys.contains(&rv.session_key)
                    && is_session_eligible(&rv.session_key).is_some()
                {
                    recent_keys.push(rv.session_key);
                }
            }

            if !recent_keys.is_empty() {
                out.push(PaletteRow::Header("Recent sessions".to_string()));
                for key in recent_keys {
                    if let Some((input, ws_name)) = is_session_eligible(&key) {
                        out.push(PaletteRow::Session {
                            session_key: key.clone(),
                            title: store
                                .effective_title(&key, &input.summary.title)
                                .to_string(),
                            agent: input.summary.agent,
                            cwd: input.summary.cwd.clone(),
                            workspace_name: ws_name,
                            match_rank: 0,
                            frecency: 0,
                        });
                    }
                }
            }

            // 2. Top-10 Most used global commands
            let global_cmds: Vec<(usize, &PaletteCommandSpec, PaletteUsage, u16)> = commands
                .iter()
                .enumerate()
                .filter(|(_, c)| c.global)
                .map(|(idx, c)| {
                    let u = stats.usage_for(&c.id);
                    let f = palette_frecency_at(u, now_ms);
                    (idx, c, u, f)
                })
                .collect();

            let mut used_cmds: Vec<(usize, &PaletteCommandSpec, PaletteUsage, u16)> = global_cmds
                .iter()
                .copied()
                .filter(|(_, _, u, _)| u.count > 0)
                .collect();
            used_cmds.sort_by(|a, b| {
                b.2.count
                    .cmp(&a.2.count)
                    .then_with(|| b.2.last_used_ms.cmp(&a.2.last_used_ms))
                    .then_with(|| a.1.label.to_lowercase().cmp(&b.1.label.to_lowercase()))
            });
            used_cmds.truncate(PALETTE_MOST_USED_LIMIT);

            let mut placed_ids: HashSet<&str> = HashSet::new();
            if !used_cmds.is_empty() {
                // Safe commands before destructive inside Most used
                used_cmds.sort_by(|a, b| {
                    a.1.destructive
                        .cmp(&b.1.destructive)
                        .then_with(|| b.2.count.cmp(&a.2.count))
                        .then_with(|| b.2.last_used_ms.cmp(&a.2.last_used_ms))
                        .then_with(|| a.1.label.to_lowercase().cmp(&b.1.label.to_lowercase()))
                });
                out.push(PaletteRow::Header("Most used".to_string()));
                for (_, c, _, frecency) in used_cmds {
                    placed_ids.insert(c.id.as_str());
                    out.push(PaletteRow::Command {
                        id: c.id.clone(),
                        label: c.label.clone(),
                        chord: c.chord.clone(),
                        category: c.category,
                        destructive: c.destructive,
                        match_rank: 0,
                        frecency,
                    });
                }
            }

            // 3. 8 Categories (deduplicated from Most used, safe before destructive)
            for cat in PaletteCategory::ALL {
                let mut cat_cmds: Vec<(usize, &PaletteCommandSpec, PaletteUsage, u16)> =
                    global_cmds
                        .iter()
                        .copied()
                        .filter(|(_, c, _, _)| {
                            c.category == cat && !placed_ids.contains(c.id.as_str())
                        })
                        .collect();
                if cat_cmds.is_empty() {
                    continue;
                }
                cat_cmds.sort_by(|a, b| {
                    a.1.destructive
                        .cmp(&b.1.destructive)
                        .then_with(|| b.2.count.cmp(&a.2.count))
                        .then_with(|| b.2.last_used_ms.cmp(&a.2.last_used_ms))
                        .then_with(|| a.0.cmp(&b.0))
                });
                out.push(PaletteRow::Header(cat.label().to_string()));
                for (_, c, _, frecency) in cat_cmds {
                    out.push(PaletteRow::Command {
                        id: c.id.clone(),
                        label: c.label.clone(),
                        chord: c.chord.clone(),
                        category: c.category,
                        destructive: c.destructive,
                        match_rank: 0,
                        frecency,
                    });
                }
            }

            out
        }
        PaletteMode::Global => {
            // Typed query: flat ranked list (no section headers)
            struct ScoredRow {
                kind_tier: u8,
                match_rank: u8,
                del_boost: bool,
                is_session: bool,
                frecency: u16,
                last_used_ms: i64,
                destructive: bool,
                label_lower: String,
                row: PaletteRow,
            }

            let ws_map: HashMap<&str, &Workspace> = store
                .workspaces
                .iter()
                .map(|w| (w.id.as_str(), w))
                .collect();
            let view_map: HashMap<&str, i64> = store
                .recent_views
                .iter()
                .map(|rv| (rv.session_key.as_str(), rv.viewed_at_ms))
                .collect();

            let mut scored: Vec<ScoredRow> = Vec::new();

            // Sessions (kind_tier = 0)
            for input in sessions {
                let lifecycle = store.session_lifecycle(&input.key, input.summary, now_ms);
                if lifecycle == SessionLifecycle::Dissolved {
                    continue;
                }
                let ws_id = store.effective_workspace_id(&input.key);
                let ws = ws_map.get(ws_id.as_str());
                let ws_name = match ws {
                    Some(ws) => {
                        if ws.archived {
                            continue;
                        }
                        ws.name.clone()
                    }
                    None => DEFAULT_WORKSPACE_NAME.to_string(),
                };
                let ws_name = match lifecycle {
                    SessionLifecycle::Done => format!("{ws_name} · Done"),
                    SessionLifecycle::Hibernated => format!("{ws_name} · Hibernated"),
                    SessionLifecycle::Active if ws.is_some_and(|ws| ws.is_snoozed_at(now_ms)) => {
                        format!("{ws_name} · Hibernated")
                    }
                    _ => ws_name,
                };
                let title = store
                    .effective_title(&input.key, &input.summary.title)
                    .to_string();
                let leaf = cwd_leaf(input.summary.cwd.as_deref());
                let rank = palette_text_match_rank(&title, q_trimmed)
                    .max(palette_text_match_rank(leaf, q_trimmed))
                    .max(palette_text_match_rank(
                        input.summary.agent.label(),
                        q_trimmed,
                    ));
                if rank == 0 {
                    continue;
                }
                let last_used_ms = view_map
                    .get(input.key.as_str())
                    .copied()
                    .unwrap_or(0)
                    .max(
                        store
                            .session_meta
                            .get(&input.key)
                            .map(|m| m.last_used_ms)
                            .unwrap_or(0),
                    )
                    .max(input.summary.updated_at_ms);
                let frecency = palette_frecency_at(
                    PaletteUsage {
                        count: 1,
                        last_used_ms,
                    },
                    now_ms,
                );
                let label_lower = title.to_lowercase();
                scored.push(ScoredRow {
                    kind_tier: 0,
                    match_rank: rank,
                    del_boost: false,
                    is_session: true,
                    frecency,
                    last_used_ms,
                    destructive: false,
                    label_lower,
                    row: PaletteRow::Session {
                        session_key: input.key.clone(),
                        title,
                        agent: input.summary.agent,
                        cwd: input.summary.cwd.clone(),
                        workspace_name: ws_name,
                        match_rank: rank,
                        frecency,
                    },
                });
            }

            // Global commands (kind_tier = 0)
            for cmd in commands.iter().filter(|c| c.global) {
                let mut rank = palette_text_match_rank(&cmd.label, q_trimmed);
                for alias in &cmd.aliases {
                    rank = rank.max(palette_text_match_rank(alias, q_trimmed));
                }
                if rank == 0 {
                    continue;
                }
                let usage = stats.usage_for(&cmd.id);
                let frecency = palette_frecency_at(usage, now_ms);
                let del_boost = del_query && is_delete_session_command(cmd);
                scored.push(ScoredRow {
                    kind_tier: 0,
                    match_rank: rank,
                    del_boost,
                    is_session: false,
                    frecency,
                    last_used_ms: usage.last_used_ms,
                    destructive: cmd.destructive,
                    label_lower: cmd.label.to_lowercase(),
                    row: PaletteRow::Command {
                        id: cmd.id.clone(),
                        label: cmd.label.clone(),
                        chord: cmd.chord.clone(),
                        category: cmd.category,
                        destructive: cmd.destructive,
                        match_rank: rank,
                        frecency,
                    },
                });
            }

            // Workspaces (live = kind_tier 1, archived = kind_tier 2)
            for ws in &store.workspaces {
                let rank = palette_text_match_rank(&ws.name, q_trimmed);
                if rank == 0 {
                    continue;
                }
                let kind_tier = if ws.archived { 2 } else { 1 };
                scored.push(ScoredRow {
                    kind_tier,
                    match_rank: rank,
                    del_boost: false,
                    is_session: false,
                    frecency: 0,
                    last_used_ms: 0,
                    destructive: false,
                    label_lower: ws.name.to_lowercase(),
                    row: PaletteRow::Workspace {
                        workspace_id: ws.id.clone(),
                        view: WorkspaceView::All,
                        name: ws.name.clone(),
                        archived: ws.archived,
                        match_rank: rank,
                    },
                });
            }

            scored.sort_by(|a, b| {
                a.kind_tier
                    .cmp(&b.kind_tier)
                    .then_with(|| b.match_rank.cmp(&a.match_rank))
                    .then_with(|| b.del_boost.cmp(&a.del_boost))
                    .then_with(|| b.is_session.cmp(&a.is_session))
                    .then_with(|| b.frecency.cmp(&a.frecency))
                    .then_with(|| b.last_used_ms.cmp(&a.last_used_ms))
                    .then_with(|| a.destructive.cmp(&b.destructive))
                    .then_with(|| a.label_lower.cmp(&b.label_lower))
            });

            scored.into_iter().map(|s| s.row).collect()
        }
    }
}

#[cfg(test)]
#[path = "workspaces_tests.rs"]
mod tests;
