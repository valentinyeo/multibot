use crate::startup_snapshot::StartupViewTarget;
use gpui_kit::{App, Global, Task};
use multibot_core::outbox::ChatOutbox;
use multibot_core::workspaces::{PaletteStats, WorkspaceStore, canonical_session_key, now_unix_ms};
use multibot_core::{DaemonTarget, FootprintSnapshot, MultibotSettings};
use multibot_proto::{
    BridgeMachineInfo, ClientRequest, PermissionPrompt, RoomSummary, ServerEvent, SessionSummary,
};
use multibot_updater::{CheckOutcome, ReleaseInfo, StagedUpdate, UpdateState};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc, oneshot};

/// Recomputes one session's approval state from the cards that remain, for every agent.
fn apply_waiting(host: &str, session: &mut SessionSummary, session_id: &str, waiting_keys: &[String]) {
    let key = canonical_session_key(host, session.agent, &session.id);
    if session.id != session_id && !waiting_keys.contains(&key) {
        return;
    }
    session.waiting_for_permission = waiting_keys.contains(&key);
    session.needs_attention |= session.waiting_for_permission;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MainSurface {
    Chat,
    Inbox,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveModal {
    None,
    Palette,
    Shortcuts,
    Changelog,
    ChatInfo,
    RoomEditor,
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum UiBridgeEvent {
    Connected {
        // Read by the legacy bridge tests only; the production handler ignores it.
        #[allow(dead_code)]
        host_label: String,
        req_tx: mpsc::UnboundedSender<ClientRequest>,
    },
    Server(ServerEvent),
    Disconnected(String),
}

#[derive(Debug)]
pub(crate) struct HostConnectionState {
    pub host_label: String,
    pub target: DaemonTarget,
    pub status: String,
    pub connected: bool,
    pub manually_disconnected: bool,
    pub reconnect_attempt: u32,
    pub daemon_tx: Option<mpsc::UnboundedSender<ClientRequest>>,
    pub shutdown_tx: Option<oneshot::Sender<()>>,
    pub connection_gen: u64,
    pub daemon_version: Option<String>,
    pub daemon_binary_hash: Option<String>,
    pub daemon_upgrade_attempted: bool,
    pub daemon_upgrade_staged: bool,
    pub sessions: Vec<SessionSummary>,
}

impl HostConnectionState {
    /// Another laptop, reached through a server. It gets no peer list and no daemon upgrade here.
    pub(crate) fn is_bridge(&self) -> bool {
        matches!(self.target, DaemonTarget::SshBridge { .. })
    }
}

#[derive(Debug)]
pub(crate) struct RepoFaviconRequest {
    pub host: String,
    pub cwd: String,
    pub dir: PathBuf,
    pub importing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostStatusSnapshot {
    pub host_label: String,
    pub status: String,
    pub connected: bool,
    pub session_count: usize,
    pub daemon_version: Option<String>,
}

/// Event fanned out over `SharedAppStore.daemon_event_tx` to all open `Ctrl+N` windows.
#[derive(Debug, Clone)]
pub(crate) struct DaemonBroadcastEvent {
    /// `0` for App-scoped daemon consumer; non-zero (`view_id`) for direct single-view test calls.
    pub origin_view_id: u64,
    pub host_label: String,
    /// True when an App-scoped `pending_older_page_before` entry matched and was consumed
    /// for this `ServerEvent::History`.
    pub is_older_page_hint: bool,
    pub event: ServerEvent,
}

/// App-scoped shared offline outbox state so all `Ctrl+N` windows enqueue, cancel,
/// persist, and flush offline prompts against a single authoritative queue (never
/// re-loading or double-flushing the same entries across sibling windows on `HelloAck`).
#[derive(Debug, Default)]
pub(crate) struct SharedChatOutbox {
    pub outbox: ChatOutbox,
    pub loaded_from_disk: bool,
    pub persist_to_disk: bool,
}

/// Internal runtime events pushed from background updater tasks to the GPUI app/view.
pub(crate) enum UpdateBridgeEvent {
    CheckCompleted {
        outcome: CheckOutcome,
        manual: bool,
    },
    CheckFailed {
        message: String,
        manual: bool,
    },
    DownloadProgress {
        version: String,
        bytes_done: u64,
        bytes_total: Option<u64>,
    },
    Verifying {
        version: String,
    },
    StagedReady(StagedUpdate),
    ApplySucceeded,
    RestartSucceeded,
    Failed {
        message: String,
        retryable: bool,
    },
}

/// Command row contributed to `Ctrl+K` by pluggable modules (e.g., `update_ui.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteEntry {
    pub id: String,
    pub label: String,
    pub chord: String,
    pub category: &'static str,
}

/// Compares all user-visible fields of [`MultibotSettings`], ignoring background-only HTTP ETag
/// caching metadata (`last_update_etag`) and slash command use counts, so neither triggers spurious
/// sibling window redraws (`cx.notify()`).
pub(crate) fn settings_visible_eq(a: &MultibotSettings, b: &MultibotSettings) -> bool {
    let MultibotSettings {
        browser_split_ratio: a_split,
        computer_split_ratio: a_computer_split,
        voice: a_voice,
        gpu: a_gpu,
        ssh_hosts: a_hosts,
        enable_local_host: a_local,
        local_projects_dir: a_projects,
        selected_host: a_sel,
        sidebar_mode: a_sb,
        shell_fullscreen: a_full,
        chat_font_size_pt: a_font,
        queue_while_working: a_queue,
        ui_scale_pct: a_scale,
        dismissed_update_version: a_dis,
        last_update_etag: _,
        auto_check_updates: a_auto,
        theme: a_theme,
        keep_running_in_tray: a_tray,
        allow_agent_usage_limits: a_agent_usage,
        fold_old_background_updates: a_fold,
        show_sidebar_groups: a_groups,
        all_sidebar_smart_sections: a_smart,
        all_sidebar_section_unread: a_smart_unread,
        all_sidebar_section_proactive: a_smart_proactive,
        all_sidebar_section_idle: a_smart_idle,
        slash_command_usage: _,
    } = a;
    let MultibotSettings {
        browser_split_ratio: b_split,
        computer_split_ratio: b_computer_split,
        voice: b_voice,
        gpu: b_gpu,
        ssh_hosts: b_hosts,
        enable_local_host: b_local,
        local_projects_dir: b_projects,
        selected_host: b_sel,
        sidebar_mode: b_sb,
        shell_fullscreen: b_full,
        chat_font_size_pt: b_font,
        queue_while_working: b_queue,
        ui_scale_pct: b_scale,
        dismissed_update_version: b_dis,
        last_update_etag: _,
        auto_check_updates: b_auto,
        theme: b_theme,
        keep_running_in_tray: b_tray,
        allow_agent_usage_limits: b_agent_usage,
        fold_old_background_updates: b_fold,
        show_sidebar_groups: b_groups,
        all_sidebar_smart_sections: b_smart,
        all_sidebar_section_unread: b_smart_unread,
        all_sidebar_section_proactive: b_smart_proactive,
        all_sidebar_section_idle: b_smart_idle,
        slash_command_usage: _,
    } = b;
    a_split == b_split
        && a_computer_split == b_computer_split
        && a_voice == b_voice
        && a_gpu == b_gpu
        && a_hosts == b_hosts
        && a_local == b_local
        && a_projects == b_projects
        && a_sel == b_sel
        && a_sb == b_sb
        && a_full == b_full
        && a_queue == b_queue
        && a_font == b_font
        && a_scale == b_scale
        && a_dis == b_dis
        && a_auto == b_auto
        && a_theme == b_theme
        && a_tray == b_tray
        && a_agent_usage == b_agent_usage
        && a_fold == b_fold
        && a_groups == b_groups
        && a_smart == b_smart
        && a_smart_unread == b_smart_unread
        && a_smart_proactive == b_smart_proactive
        && a_smart_idle == b_smart_idle
}

/// Shared multi-window GPUI `Global` store synchronized across all OS windows (`Ctrl+N`).
#[derive(Debug)]
pub(crate) struct SharedAppStore {
    pub pending_permissions: HashMap<String, Vec<PermissionPrompt>>,
    pub(crate) host_connections: HashMap<String, HostConnectionState>,
    /// The laptops each server announced on its current connection, by host label.
    pub(crate) vps_bridge_machines: HashMap<String, Vec<BridgeMachineInfo>>,
    /// Set by the first announcement, so a disconnect can move a laptop to another server.
    pub(crate) bridge_runtime: Option<Arc<tokio::runtime::Runtime>>,
    pub(crate) host_sessions: Vec<(String, SessionSummary)>,
    /// Rooms per connected host (MBRU-10), applied once at App scope for every window.
    pub(crate) host_rooms: HashMap<String, Vec<RoomSummary>>,
    /// Harness CLI versions per host, so a new `Ctrl+N` window starts with what is known.
    pub(crate) host_cli_versions: crate::provider_switch::HostCliVersions,
    /// Subscription quotas per host, read by `Settings → Usage` in every window.
    pub(crate) usage_limits: crate::settings::usage::UsageLimitsUi,
    /// Windows currently watching each `(host, session_id)` over the shared daemon connection.
    pub(crate) watched_session_refs: HashMap<(String, String), usize>,
    /// Open docked browser panes per view: `view_id -> [(session_key, active_url)]`.
    pub open_browser_sessions: HashMap<u64, Vec<(String, Option<String>)>>,
    /// Monotonic trigger bumped whenever any window runs `Browser: Close all browser windows`.
    pub browser_close_all_seq: u64,
    pub settings: MultibotSettings,
    pub sessions: Vec<SessionSummary>,
    pub workspace_store: WorkspaceStore,
    pub reminder_wake_seq: u64,
    pub reminder_deadline_ms: Option<i64>,
    pub reminder_timer: Option<Task<()>>,
    pub palette_stats: PaletteStats,
    pub unread_only: bool,
    pub connected_host: Option<String>,
    pub connection_status: String,
    pub daemon_tx: Option<mpsc::UnboundedSender<ClientRequest>>,
    /// Broadcast channel fanning out [`DaemonBroadcastEvent`]s to open `Ctrl+N` windows
    /// (`origin_view_id == 0` for App-scoped daemon consumer; non-zero for direct single-view test calls).
    pub daemon_event_tx: broadcast::Sender<DaemonBroadcastEvent>,
    /// App-scoped queue of requested `before_offset` older-page boundaries per `session_id`,
    /// populated on `load_older_history` and consumed/pruned on incoming `ServerEvent::History`
    /// so all sibling windows receive an exact `is_older_page_hint` without misclassifying
    /// partial trailing `.jsonl` lines.
    pub pending_older_page_before: HashMap<String, VecDeque<u64>>,
    pub repo_favicon_requests: HashMap<String, RepoFaviconRequest>,
    /// App-scoped shared offline outbox so multi-window `HelloAck` flushes each entry exactly once.
    pub shared_chat_outbox: Arc<Mutex<SharedChatOutbox>>,
    /// Monotonic global daemon connection generation (guards against stale `UiBridgeEvent`s across windows).
    pub connection_gen: u64,
    /// App-scoped shutdown handle for the active Tokio daemon task (dropped on reconnect or `window_count == 0`).
    pub connection_shutdown_tx: Option<oneshot::Sender<()>>,
    /// Active daemon target stored at App scope for reconnect and remote upgrade guards.
    pub connected_target: Option<DaemonTarget>,
    /// One-shot remote `multibotd` upgrade guard per user-initiated connection.
    // Written on connect and asserted by the reconnect tests; no production reader yet.
    #[allow(dead_code)]
    pub daemon_upgrade_attempted: bool,
    pub daemon_version: Option<String>,
    pub daemon_binary_hash: Option<String>,
    /// Latest user-facing notice emitted by App-scoped daemon events (monotonic seq avoids re-showing).
    pub daemon_notice: Option<String>,
    pub daemon_notice_seq: u64,
    // Keep the host and text so a matching daemon cannot clear another host's notice.
    pub daemon_upgrade_notice: Option<(String, String)>,
    /// Original CLI args preserved across update relaunch & manual restart (including `--gpu=...`).
    pub preserved_cli_args: Vec<String>,
    /// Shared update action sender so any `Ctrl+N` window can trigger Check / Update / Restart.
    pub update_action_tx: Option<mpsc::UnboundedSender<crate::update_ui::UpdateUiAction>>,
    /// Ensures only one 5-minute background update poller runs per process.
    pub update_poller_started: bool,
    /// True while a manual update check/download/restart action is running at App scope.
    pub update_in_flight: bool,
    /// Latest discovered release cached at App scope (survives Window 1 closing).
    pub update_last_release: Option<ReleaseInfo>,
    /// Latest update state shared across sibling windows.
    pub update_state: UpdateState,
    /// Latest user-facing notice emitted by App-scoped updater events (monotonic seq avoids re-showing).
    pub update_notice: Option<String>,
    pub update_notice_seq: u64,
    /// Optional settings path override used by tests for isolated App-scoped updater persistence.
    pub update_settings_path_override: Option<PathBuf>,
    pub account: crate::account::AccountUi,
    pub persist_to_disk: bool,
    pub startup_view_target: Option<StartupViewTarget>,
    pub last_startup_view: StartupViewTarget,
    pub startup_snapshot_path_override: Option<PathBuf>,
    pub startup_chat_cache_dir_override: Option<PathBuf>,
    pub startup_snapshot_writer: Option<crate::startup_snapshot_writer::StartupSnapshotWriter>,
    pub window_count: usize,
    pub tray: crate::tray_policy::TrayState,
    pub(crate) system_notifications: crate::system_notifications::SystemNotificationState,
    pub revision: u64,
}

impl Global for SharedAppStore {}

impl Drop for SharedAppStore {
    fn drop(&mut self) {
        if self.persist_to_disk {
            self.flush_startup_snapshot();
            crate::workspace_persistence::flush();
        }
    }
}

impl SharedAppStore {
    pub(crate) fn schedule_reminder_timer(cx: &mut App) {
        let now = now_unix_ms();
        let store = cx.global_mut::<Self>();
        let deadline = store.workspace_store.next_deadline_ms(now);
        if store.reminder_deadline_ms == deadline {
            return;
        }
        store.reminder_timer = None;
        store.reminder_deadline_ms = deadline;
        let Some(at) = deadline else { return };
        let task = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    at.saturating_sub(now_unix_ms()).max(0) as u64,
                ))
                .await;
            cx.update(|cx| {
                let store = cx.global_mut::<Self>();
                store.reminder_timer = None;
                store.reminder_deadline_ms = None;
                let woken = store.workspace_store.wake_due_workspaces(now_unix_ms());
                let sessions_woke = store.workspace_store.wake_due_sessions(now_unix_ms());
                if (!woken.is_empty() || sessions_woke) && store.persist_to_disk {
                    let _ = crate::workspace_persistence::save(&store.workspace_store);
                }
                store.reminder_wake_seq = store.reminder_wake_seq.wrapping_add(1);
                store.bump_revision();
                Self::schedule_reminder_timer(cx);
            });
        });
        cx.global_mut::<Self>().reminder_timer = Some(task);
    }

    pub(crate) fn new(settings: MultibotSettings) -> Self {
        let (daemon_event_tx, _) = broadcast::channel(256);
        Self {
            host_connections: HashMap::new(),
            vps_bridge_machines: HashMap::new(),
            bridge_runtime: None,
            host_sessions: Vec::new(),
            host_rooms: HashMap::new(),
            host_cli_versions: HashMap::new(),
            usage_limits: Default::default(),
            watched_session_refs: HashMap::new(),
            open_browser_sessions: HashMap::new(),
            browser_close_all_seq: 0,
            settings,
            sessions: Vec::new(),
            workspace_store: WorkspaceStore::new(),
            reminder_wake_seq: 0,
            reminder_deadline_ms: None,
            reminder_timer: None,
            palette_stats: PaletteStats::default(),
            unread_only: false,
            connected_host: None,
            connection_status: "Offline".to_string(),
            daemon_tx: None,
            daemon_event_tx,
            pending_permissions: HashMap::new(),
            pending_older_page_before: HashMap::new(),
            repo_favicon_requests: HashMap::new(),
            shared_chat_outbox: Arc::new(Mutex::new(SharedChatOutbox::default())),
            connection_gen: 0,
            connection_shutdown_tx: None,
            connected_target: None,
            daemon_upgrade_attempted: false,
            daemon_version: None,
            daemon_binary_hash: None,
            daemon_notice: None,
            daemon_notice_seq: 0,
            daemon_upgrade_notice: None,
            preserved_cli_args: Vec::new(),
            update_action_tx: None,
            update_poller_started: false,
            update_in_flight: false,
            update_last_release: None,
            update_state: UpdateState::Idle,
            update_notice: None,
            update_notice_seq: 0,
            update_settings_path_override: None,
            account: crate::account::AccountUi::default(),
            persist_to_disk: false,
            startup_view_target: None,
            last_startup_view: StartupViewTarget::default(),
            startup_snapshot_path_override: None,
            startup_chat_cache_dir_override: None,
            startup_snapshot_writer: None,
            window_count: 0,
            tray: Default::default(),
            system_notifications: Default::default(),
            revision: 0,
        }
    }

    pub(crate) fn new_persisted_with_args(
        settings: MultibotSettings,
        preserved_cli_args: Vec<String>,
    ) -> Self {
        let (daemon_event_tx, _) = broadcast::channel(256);
        let mut store = Self {
            host_connections: HashMap::new(),
            vps_bridge_machines: HashMap::new(),
            bridge_runtime: None,
            host_sessions: Vec::new(),
            host_rooms: HashMap::new(),
            host_cli_versions: HashMap::new(),
            usage_limits: Default::default(),
            watched_session_refs: HashMap::new(),
            open_browser_sessions: HashMap::new(),
            browser_close_all_seq: 0,
            settings,
            sessions: Vec::new(),
            workspace_store: WorkspaceStore::load(),
            reminder_wake_seq: 0,
            reminder_deadline_ms: None,
            reminder_timer: None,
            palette_stats: PaletteStats::load(),
            unread_only: false,
            connected_host: None,
            connection_status: "Offline".to_string(),
            daemon_tx: None,
            daemon_event_tx,
            pending_permissions: HashMap::new(),
            pending_older_page_before: HashMap::new(),
            repo_favicon_requests: HashMap::new(),
            shared_chat_outbox: Arc::new(Mutex::new(SharedChatOutbox::default())),
            connection_gen: 0,
            connection_shutdown_tx: None,
            connected_target: None,
            daemon_upgrade_attempted: false,
            daemon_version: None,
            daemon_binary_hash: None,
            daemon_notice: None,
            daemon_notice_seq: 0,
            daemon_upgrade_notice: None,
            preserved_cli_args,
            update_action_tx: None,
            update_poller_started: false,
            update_in_flight: false,
            update_last_release: None,
            update_state: UpdateState::Idle,
            update_notice: None,
            update_notice_seq: 0,
            update_settings_path_override: None,
            account: crate::account::AccountUi::default(),
            persist_to_disk: true,
            startup_view_target: None,
            last_startup_view: StartupViewTarget::default(),
            startup_snapshot_path_override: None,
            startup_chat_cache_dir_override: None,
            startup_snapshot_writer: None,
            window_count: 0,
            tray: Default::default(),
            system_notifications: Default::default(),
            revision: 0,
        };
        if let Some(snapshot) = multibot_core::startup_snapshot::load_from_path(
            &MultibotSettings::startup_snapshot_path(),
        ) {
            store.hydrate_startup_snapshot(snapshot);
        }
        store
    }

    pub(crate) fn init(cx: &mut App, settings: MultibotSettings) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::new(settings));
        }
    }

    pub(crate) fn init_persisted_with_args(
        cx: &mut App,
        settings: MultibotSettings,
        preserved_cli_args: Vec<String>,
    ) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::new_persisted_with_args(settings, preserved_cli_args));
        }
    }

    pub(crate) fn apply_harness_switch(
        &mut self,
        host: &str,
        previous: &SessionSummary,
        session: &SessionSummary,
    ) {
        let old = canonical_session_key(host, previous.agent, &previous.id);
        let new = canonical_session_key(host, session.agent, &session.id);
        self.workspace_store.replace_session_key(&old, &new);
        if let Some(connection) = self.host_connections.get_mut(host) {
            connection
                .sessions
                .retain(|s| s.id != previous.id && s.id != session.id);
            connection.sessions.insert(0, session.clone());
            self.rebuild_merged_sessions();
        } else {
            self.sessions
                .retain(|s| s.id != previous.id && s.id != session.id);
            self.sessions.insert(0, session.clone());
        }
        if self.persist_to_disk {
            let _ = crate::workspace_persistence::save(&self.workspace_store);
        }
        self.bump_revision();
    }

    /// Lists a fork in its source's workspace. Safe to repeat, since every window applies it.
    pub(crate) fn apply_session_forked(
        &mut self,
        host: &str,
        source_id: &str,
        session: &SessionSummary,
    ) {
        let source = canonical_session_key(host, session.agent, source_id);
        let fork = canonical_session_key(host, session.agent, &session.id);
        let connection = self.host_connections.get_mut(host);
        let on_host = connection.is_some();
        let sessions = connection.map_or(&mut self.sessions, |connection| &mut connection.sessions);
        if let Some(known) = sessions
            .iter_mut()
            .find(|known| known.id == session.id && known.agent == session.agent)
        {
            *known = session.clone();
        } else {
            sessions.insert(0, session.clone());
        }
        self.workspace_store.copy_session_workspace(&source, &fork);
        if on_host {
            self.rebuild_merged_sessions();
        }
        if self.persist_to_disk {
            let _ = crate::workspace_persistence::save(&self.workspace_store);
        }
        self.bump_revision();
    }

    pub(crate) fn apply_permission_event(&mut self, host: &str, event: &ServerEvent) -> bool {
        let session_id = match event {
            ServerEvent::PermissionRequest { prompt } => {
                let key = canonical_session_key(host, prompt.agent, &prompt.session_id);
                let pending = self.pending_permissions.entry(key).or_default();
                if let Some(existing) = pending
                    .iter_mut()
                    .find(|p| p.request_id == prompt.request_id)
                {
                    *existing = prompt.clone();
                } else {
                    pending.push(prompt.clone());
                }
                prompt.session_id.clone()
            }
            ServerEvent::PermissionResolved {
                session_id,
                request_id,
            } => {
                // The answer names a session and a request, never an agent: a Codex or
                // Antigravity card must be removed by its own key, not by a guess. The same
                // session can be open on two hosts, so the host has to match too.
                let mut emptied = Vec::new();
                for (key, prompts) in self.pending_permissions.iter_mut() {
                    prompts.retain(|p| {
                        !(*key == canonical_session_key(host, p.agent, &p.session_id)
                            && p.session_id == *session_id
                            && p.request_id == *request_id)
                    });
                    if prompts.is_empty() {
                        emptied.push(key.clone());
                    }
                }
                for key in emptied {
                    self.pending_permissions.remove(&key);
                }
                session_id.clone()
            }
            _ => return false,
        };
        // Recompute attention from the cards that actually remain, for every agent.
        let waiting_keys: Vec<String> = self.pending_permissions.keys().cloned().collect();
        if let Some(connection) = self.host_connections.get_mut(host) {
            for session in connection.sessions.iter_mut() {
                apply_waiting(host, session, &session_id, &waiting_keys);
            }
        }
        for (session_host, session) in &mut self.host_sessions {
            if session_host == host {
                apply_waiting(host, session, &session_id, &waiting_keys);
            }
        }
        if self.host_connections.is_empty() {
            for session in self.sessions.iter_mut() {
                apply_waiting(host, session, &session_id, &waiting_keys);
            }
        }
        self.bump_revision();
        true
    }

    pub(crate) fn clear_host_permissions(&mut self, host: &str) {
        self.pending_permissions.retain(|key, prompts| {
            prompts
                .first()
                .is_none_or(|p| *key != canonical_session_key(host, p.agent, &p.session_id))
        });
    }

    pub(crate) fn rebuild_merged_sessions(&mut self) {
        for host in self.host_connections.values_mut() {
            for session in &mut host.sessions {
                if self
                    .pending_permissions
                    .contains_key(&canonical_session_key(
                        &host.host_label,
                        session.agent,
                        &session.id,
                    ))
                {
                    session.waiting_for_permission = true;
                    session.needs_attention = true;
                }
            }
        }
        self.host_sessions = self
            .host_connections
            .values()
            .filter(|host| !host.manually_disconnected)
            .flat_map(|host| {
                host.sessions
                    .iter()
                    .cloned()
                    .map(move |s| (host.host_label.clone(), s))
            })
            .collect();
        self.host_sessions.sort_by(|(ha, a), (hb, b)| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| ha.cmp(hb))
                .then_with(|| a.id.cmp(&b.id))
        });
        self.sessions = self.host_sessions.iter().map(|(_, s)| s.clone()).collect();
    }

    pub(crate) fn refresh_connection_summary(&mut self) {
        if self.host_connections.is_empty() {
            return;
        }
        let mut hosts: Vec<_> = self.host_connections.values().collect();
        hosts.sort_by(|a, b| a.host_label.cmp(&b.host_label));
        let connected = hosts.iter().filter(|h| h.connected).count();
        self.connection_status = if hosts.len() == 1 {
            let h = hosts[0];
            if h.connected {
                let version = h.daemon_version.as_deref().unwrap_or("?");
                format!(
                    "{} · v{version} · {} sessions",
                    h.host_label,
                    h.sessions.len()
                )
            } else {
                h.status.clone()
            }
        } else {
            format!(
                "{connected}/{} hosts · {} sessions",
                hosts.len(),
                self.host_sessions.len()
            )
        };
        let first = hosts.iter().find(|h| h.connected).or_else(|| hosts.first());
        self.connected_host = first.map(|h| h.host_label.clone());
        self.daemon_tx = first.and_then(|h| h.daemon_tx.clone());
        self.connected_target = first.map(|h| h.target.clone());
        self.daemon_version = first.and_then(|h| h.daemon_version.clone());
        self.daemon_binary_hash = first.and_then(|h| h.daemon_binary_hash.clone());
    }

    pub(crate) fn host_status_snapshots(&self) -> Vec<HostStatusSnapshot> {
        let mut snapshots: Vec<_> = self
            .host_connections
            .values()
            .map(|h| HostStatusSnapshot {
                host_label: h.host_label.clone(),
                status: h.status.clone(),
                connected: h.connected,
                session_count: h.sessions.len(),
                daemon_version: h.daemon_version.clone(),
            })
            .collect();
        snapshots.sort_by(|a, b| a.host_label.cmp(&b.host_label));
        snapshots
    }

    /// Every open docked browser across all OS windows, deduplicated by `session_key`
    /// with a non-empty URL preferred and sorted deterministically.
    pub(crate) fn merged_open_browser_sessions(&self) -> Vec<(String, Option<String>)> {
        let mut by_key: HashMap<String, Option<String>> = HashMap::new();
        for entries in self.open_browser_sessions.values() {
            for (key, url) in entries {
                by_key
                    .entry(key.clone())
                    .and_modify(|existing| {
                        if existing.is_none() && url.is_some() {
                            *existing = url.clone();
                        }
                    })
                    .or_insert_with(|| url.clone());
            }
        }
        let mut list: Vec<_> = by_key.into_iter().collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    pub(crate) fn bump_revision(&mut self) -> u64 {
        self.queue_sidebar_sync();
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }

    /// Records that a window is watching `key` on the shared daemon connection.
    pub(crate) fn hold_watched_session(&mut self, key: (String, String)) {
        *self.watched_session_refs.entry(key).or_insert(0) += 1;
    }

    /// Drops one window's watch on `key`. Returns `true` when no window watches it anymore.
    pub(crate) fn release_watched_session(&mut self, key: &(String, String)) -> bool {
        let Some(count) = self.watched_session_refs.get_mut(key) else {
            return true;
        };
        if *count > 1 {
            *count -= 1;
            return false;
        }
        self.watched_session_refs.remove(key);
        true
    }
}

/// Formats the RAM/CPU telemetry snippet rendered in the sidebar status card.
/// Clamps non-finite (`NaN`/`±inf`), negative, and `-0.0` values to `0.0` to prevent formatting jitter.
pub(crate) fn format_footprint(snapshot: &FootprintSnapshot) -> String {
    let mem = if snapshot.memory_mb.is_finite() && snapshot.memory_mb > 0.0 {
        snapshot.memory_mb
    } else {
        0.0
    };
    let cpu = if snapshot.cpu_percent.is_finite() && snapshot.cpu_percent > 0.0 {
        snapshot.cpu_percent
    } else {
        0.0
    };
    format!("{mem:.1} MB · {cpu:.1}% CPU")
}

/// Hard Invariant #4 guard: updates `current` & `current_label` and returns `true`
/// ONLY when the formatted RAM/CPU string actually changes.
pub(crate) fn update_footprint_if_changed(
    current: &mut FootprintSnapshot,
    current_label: &mut String,
    next: FootprintSnapshot,
) -> bool {
    let next_label = format_footprint(&next);
    if next_label == *current_label {
        return false;
    }
    *current = next;
    *current_label = next_label;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn reminder_timer_rearms_cancels_and_wakes_overdue_snooze(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            SharedAppStore::init(cx, MultibotSettings::default());
            let now = now_unix_ms();
            cx.global_mut::<SharedAppStore>()
                .workspace_store
                .set_reminder("a", Some(now + 60_000), None);
            SharedAppStore::schedule_reminder_timer(cx);
            assert_eq!(
                cx.global::<SharedAppStore>().reminder_deadline_ms,
                Some(now + 60_000)
            );
            cx.global_mut::<SharedAppStore>()
                .workspace_store
                .set_reminder("b", Some(now + 30_000), None);
            SharedAppStore::schedule_reminder_timer(cx);
            assert_eq!(
                cx.global::<SharedAppStore>().reminder_deadline_ms,
                Some(now + 30_000)
            );
            cx.global_mut::<SharedAppStore>()
                .workspace_store
                .set_reminder("a", None, None);
            cx.global_mut::<SharedAppStore>()
                .workspace_store
                .set_reminder("b", None, None);
            SharedAppStore::schedule_reminder_timer(cx);
            assert!(cx.global::<SharedAppStore>().reminder_timer.is_none());
            cx.global_mut::<SharedAppStore>()
                .workspace_store
                .snooze_workspace(
                    multibot_core::workspaces::DEFAULT_WORKSPACE_ID,
                    now - 1,
                    now - 2,
                )
                .unwrap();
            SharedAppStore::schedule_reminder_timer(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let store = cx.global::<SharedAppStore>();
            assert!(store.reminder_deadline_ms.is_none());
            assert!(store.reminder_timer.is_none());
            assert!(
                store
                    .workspace_store
                    .snoozed_workspaces(now_unix_ms())
                    .is_empty()
            );
            assert_eq!(store.reminder_wake_seq, 1);
        });
    }

    #[test]
    fn identical_values_do_not_trigger_notify() {
        let mut snap = FootprintSnapshot {
            memory_mb: 42.3,
            cpu_percent: 0.0,
        };
        let mut label = format_footprint(&snap);
        let changed = update_footprint_if_changed(
            &mut snap,
            &mut label,
            FootprintSnapshot {
                memory_mb: 42.3,
                cpu_percent: 0.0,
            },
        );
        assert!(!changed);
        assert_eq!(label, "42.3 MB · 0.0% CPU");
    }

    #[test]
    fn sub_tenth_jitter_does_not_trigger_notify() {
        let mut snap = FootprintSnapshot {
            memory_mb: 42.31,
            cpu_percent: 0.02,
        };
        let mut label = format_footprint(&snap);
        assert_eq!(label, "42.3 MB · 0.0% CPU");

        let changed = update_footprint_if_changed(
            &mut snap,
            &mut label,
            FootprintSnapshot {
                memory_mb: 42.34,
                cpu_percent: 0.04,
            },
        );
        assert!(!changed);
        assert_eq!(label, "42.3 MB · 0.0% CPU");
    }

    #[test]
    fn visible_memory_or_cpu_change_triggers_notify() {
        let mut snap = FootprintSnapshot {
            memory_mb: 42.31,
            cpu_percent: 0.0,
        };
        let mut label = format_footprint(&snap);

        assert!(update_footprint_if_changed(
            &mut snap,
            &mut label,
            FootprintSnapshot {
                memory_mb: 42.41,
                cpu_percent: 0.0,
            },
        ));
        assert_eq!(label, "42.4 MB · 0.0% CPU");

        assert!(update_footprint_if_changed(
            &mut snap,
            &mut label,
            FootprintSnapshot {
                memory_mb: 42.41,
                cpu_percent: 0.2,
            },
        ));
        assert_eq!(label, "42.4 MB · 0.2% CPU");
    }

    #[test]
    fn negative_zero_normalizes_cleanly() {
        let label = format_footprint(&FootprintSnapshot {
            memory_mb: -0.0,
            cpu_percent: -0.0,
        });
        assert_eq!(label, "0.0 MB · 0.0% CPU");
    }

    #[test]
    fn non_finite_and_negative_values_clamp_and_suppress_redraws() {
        let cases = [
            FootprintSnapshot {
                memory_mb: f64::INFINITY,
                cpu_percent: f32::INFINITY,
            },
            FootprintSnapshot {
                memory_mb: f64::NEG_INFINITY,
                cpu_percent: f32::NEG_INFINITY,
            },
            FootprintSnapshot {
                memory_mb: f64::NAN,
                cpu_percent: f32::NAN,
            },
            FootprintSnapshot {
                memory_mb: -12.5,
                cpu_percent: -3.4,
            },
        ];

        for snap in cases {
            assert_eq!(format_footprint(&snap), "0.0 MB · 0.0% CPU");
        }

        let mut current = FootprintSnapshot {
            memory_mb: 0.0,
            cpu_percent: 0.0,
        };
        let mut label = format_footprint(&current);
        assert_eq!(label, "0.0 MB · 0.0% CPU");

        for snap in cases {
            assert!(
                !update_footprint_if_changed(&mut current, &mut label, snap),
                "repeated non-finite/negative snapshot should not trigger cx.notify()"
            );
            assert_eq!(label, "0.0 MB · 0.0% CPU");
        }
    }

    #[test]
    fn shared_app_store_defaults() {
        let store = SharedAppStore::new(MultibotSettings::default());
        assert_eq!(store.window_count, 0);
        assert!(store.sessions.is_empty());
        assert_eq!(store.settings, MultibotSettings::default());
    }
}
