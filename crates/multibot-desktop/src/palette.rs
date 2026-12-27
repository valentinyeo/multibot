#[path = "palette_catalog.rs"]
mod catalog;
#[path = "palette_commands.rs"]
mod commands;
#[path = "palette_folder_rank.rs"]
mod folder_rank;
#[path = "hibernate_time.rs"]
mod hibernate_time;
#[path = "palette_launcher.rs"]
mod launcher;
#[path = "palette_proactive.rs"]
mod proactive;
#[path = "palette_project.rs"]
mod project;

pub(crate) use launcher::DraftLauncherScope;
use hibernate_time::{HIBERNATE_INDEFINITE_ID, HIBERNATE_PRESETS, parse_hibernate_query};
#[path = "shortcuts_modal.rs"]
mod shortcuts_modal;

use crate::app::{CloseOverlay, MultibotView};
use crate::icons::{self, lucide_icon};
use crate::sidebar::InlineRenameState;
use crate::state::{ActiveModal, MainSurface};
use crate::theme::{self, RADIUS_CHIP, RADIUS_MODAL, RADIUS_ROW};
use gpui_kit::{
    ClipboardItem, Context, Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Role, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Subscription, TestSupportExt, Window,
    base::TestTextExt,
    component::{
        Sizable,
        button::Button,
        h_flex,
        input::{self, Input, InputEvent},
        label::Label,
        v_flex,
    },
    div, hsla,
    prelude::FluentBuilder,
    px,
};
use multibot_core::SidebarMode;
use multibot_core::workspaces::{
    PaletteCategory, PaletteCommandSpec, PaletteRow, PaletteStats, RESERVED_OTHER_NAME,
    STARRED_WORKSPACE_ID, WorkspaceStore, WorkspaceView, normalize_folder_path, now_unix_ms,
    rank_palette,
};
use multibot_keys::{ALL_CATEGORIES, by_category};
use multibot_proto::{AgentKind, ClientRequest, GitHubRepoSummary, PermissionLevel};

const PERMISSION_CHOICES: [(&str, &str, Option<PermissionLevel>, &str); 3] = [
    (
        "pal-permission-full-access",
        "Full access (default)",
        None,
        "Bypass all approvals",
    ),
    (
        "pal-permission-auto",
        "Auto",
        Some(PermissionLevel::Auto),
        "Auto-approve safe edits",
    ),
    (
        "pal-permission-ask",
        "Ask",
        Some(PermissionLevel::Ask),
        "Require approval",
    ),
];

/// Inset from the palette modal's inner edge to the one leading edge that the
/// search text, banner text, section headers, and row labels share.
/// List rows reach it through the list's 8px padding plus each row's 12px padding.
const PALETTE_LEAD_INSET: f32 = 20.0;

/// Default width of the centered Command Palette modal.
const PALETTE_WIDTH: f32 = 560.0;

/// Left-dock layout keeps this margin from the window edge and the right-hand pane.
const PALETTE_LEFT_DOCK_MIN_MARGIN: f32 = 16.0;

/// The palette never shrinks below this width when docked left of a pane.
const PALETTE_LEFT_DOCK_MIN_WIDTH: f32 = 280.0;

/// Matches the drag handle width in `render_chat_browser_split`.
#[cfg(any(windows, test))]
const PALETTE_BROWSER_SPLIT_HANDLE_WIDTH_PX: f32 = 6.0;

/// Horizontal placement for a Command Palette docked left of a right-hand native pane.
///
/// `available_right_edge` is the left edge of the Computer View or docked Browser pane.
/// Returns `(left_padding_px, modal_width_px)`, guaranteeing `left + width <= right_edge`
/// whenever the edge can fit the minimum palette width plus margins.
fn palette_left_dock_layout(available_right_edge: Option<f32>) -> (f32, f32) {
    match available_right_edge {
        Some(right_edge) if right_edge > 0.0 => {
            let max_w = (right_edge - PALETTE_LEFT_DOCK_MIN_MARGIN * 2.0)
                .max(PALETTE_LEFT_DOCK_MIN_WIDTH);
            let width = PALETTE_WIDTH
                .min(max_w)
                .min((right_edge - 8.0).max(PALETTE_LEFT_DOCK_MIN_WIDTH));
            let left = ((right_edge - width) * 0.5)
                .max(PALETTE_LEFT_DOCK_MIN_MARGIN)
                .min((right_edge - width - 8.0).max(8.0));
            (left, width)
        }
        _ => (24.0, PALETTE_WIDTH),
    }
}

/// Compact host/path subtitle for an open browser session in the Ctrl+K picker.
fn compact_browser_url(url: Option<&str>) -> String {
    let Some(url) = url.map(str::trim).filter(|url| !url.is_empty() && *url != "about:blank") else {
        return "Browser open".into();
    };
    let trimmed = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let compact = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if compact.is_empty() {
        return "Browser open".into();
    }
    let mut out: String = compact.chars().take(64).collect();
    if compact.chars().count() > 64 {
        out.push('…');
    }
    out
}

/// Agent a directory-picker create or clone spawns once the folder exists on `host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingSpawnDir {
    pub(crate) host: String,
    pub(crate) agent: AgentKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionDirectoryPicker {
    agent: AgentKind,
    host: String,
    directories: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionHostPicker {
    agent: AgentKind,
    hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReminderTarget {
    /// One chat, or every marked Inbox chat.
    Sessions(Vec<String>),
    Workspace(String),
}

impl ReminderTarget {
    pub(crate) fn sessions(keys: Vec<String>) -> Option<Self> {
        (!keys.is_empty()).then_some(Self::Sessions(keys))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum PaletteMode {
    #[default]
    Global,
    Workspaces,
    PickWorkspaceForFavicon {
        clear: bool,
    },
    PickWorkspaceForFolders,
    ManageWorkspaceFolders {
        workspace_id: String,
    },
    TabContext {
        target_session_key: String,
    },
    DraftProjectPicker {
        scope: DraftLauncherScope,
    },
    DraftCloneTarget {
        repo: GitHubRepoSummary,
        return_scope: DraftLauncherScope,
        return_query: String,
    },
    ProviderPicker,
    PermissionPicker,
    ProactivePicker {
        session_key: String,
    },
    ServerShells,
    ShellKillConfirm {
        target: String,
    },
    DissolveWorkspace {
        workspace_id: String,
    },
    MoveSessionToWorkspace {
        session_key: String,
    },
    AssignSessionGroup {
        session_key: String,
    },
    CreateSessionGroup {
        session_key: String,
    },
    RenameGroupPicker {
        workspace_id: String,
    },
    RenameGroup {
        group_id: String,
    },
    RenameWorkspacePicker,
    RenameWorkspace {
        workspace_id: String,
    },
    PickWorkspaceForArchive,
    PickArchivedWorkspaceToRestore,
    PickWorkspaceForDelete,
    OpenBrowserSessions,
    ConfirmDeleteWorkspace {
        workspace_id: String,
    },
    HostPicker(SessionHostPicker),
    DirectoryPicker(SessionDirectoryPicker),
    Reminder {
        target: ReminderTarget,
        wake_on_reply: bool,
        query_clock: Option<(String, i64)>,
    },
}

impl PaletteMode {
    pub(crate) fn target_session_key(&self) -> Option<&str> {
        if let Self::TabContext { target_session_key } = self {
            Some(target_session_key)
        } else {
            None
        }
    }

    pub(crate) fn wake_on_reply(&self) -> bool {
        matches!(
            self,
            Self::Reminder {
                wake_on_reply: true,
                ..
            }
        )
    }

    fn toggle_wake_on_reply(&mut self) {
        if let Self::Reminder { wake_on_reply, .. } = self {
            *wake_on_reply = !*wake_on_reply;
        }
    }
}

#[derive(Default)]
pub(crate) struct PaletteState {
    pub stats: PaletteStats,
    pub selected_index: usize,
    pub mode: PaletteMode,
    pub input_sub: Option<Subscription>,
    pub persist_to_disk: bool,
    pub scroll_handle: ScrollHandle,
}

impl PaletteState {
    pub(crate) fn reset(&mut self) {
        self.mode = PaletteMode::Global;
        self.selected_index = 0;
        self.scroll_handle.scroll_to_item(0);
    }
}

impl MultibotView {
    pub(crate) fn close_palette(&mut self) {
        self.palette_state.reset();
        self.active_modal = ActiveModal::None;
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.table_modal_state.is_open() {
            self.table_modal_state.close();
        }
        #[cfg(windows)]
        self.hide_browser_pane();
        self.active_modal = ActiveModal::Palette;
        self.palette_state.reset();
        self.ensure_palette_input_subscription(window, cx);
        self.inputs.palette_input.update(cx, |state, cx| {
            state.set_placeholder("Search sessions and commands...", window, cx);
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn open_group_rename_prompt(
        &mut self,
        group_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .sidebar_state
            .workspace_store
            .groups
            .iter()
            .find(|group| group.id == group_id)
            .map(|group| group.name.clone())
        else {
            self.notice = Some("That group no longer exists.".into());
            cx.notify();
            return;
        };
        self.palette_state.mode = PaletteMode::RenameGroup { group_id };
        self.palette_state.selected_index = 0;
        self.palette_state.scroll_handle.scroll_to_item(0);
        self.inputs.palette_input.update(cx, |input, cx| {
            input.set_placeholder("New group name…", window, cx);
            input.set_value(name, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn request_project_dirs(&self) {
        if self.connection.host_txs.is_empty() {
            if let Some(tx) = &self.connection.daemon_tx {
                let _ = tx.send(ClientRequest::ListProjectDirs);
            }
        } else {
            for tx in self
                .connection
                .host_txs
                .values()
                .filter(|tx| !tx.is_closed())
            {
                let _ = tx.send(ClientRequest::ListProjectDirs);
            }
        }
    }

    pub(crate) fn open_draft_project_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = &mut self.chat_state.draft_session {
            draft.open_picker = None;
        } else {
            return;
        }
        self.request_project_dirs();
        self.open_palette(window, cx);
        self.palette_state.mode = PaletteMode::DraftProjectPicker {
            scope: DraftLauncherScope::All,
        };
        self.inputs.palette_input.update(cx, |input, cx| {
            input.set_placeholder(launcher::DRAFT_LAUNCHER_PLACEHOLDER, window, cx);
        });
    }

    /// Every folder on every connected host plus one "No project" per host, most likely first.
    fn draft_project_choices(&self) -> Vec<folder_rank::FolderChoice> {
        let inputs = self.session_inputs();
        let mut choices = Vec::new();
        for host in self.connected_project_hosts() {
            // Discovered folders come first: git remotes are keyed by the daemon's spelling.
            let mut directories = self
                .connection
                .host_project_dirs
                .get(&host)
                .cloned()
                .unwrap_or_default();
            directories.sort();
            let mut session_dirs: Vec<String> = inputs
                .iter()
                .filter(|input| input.host == host)
                .filter_map(|input| input.summary.cwd.clone())
                .collect();
            session_dirs.sort();
            let mut seen = std::collections::HashSet::new();
            for path in directories.into_iter().chain(session_dirs) {
                if path != "."
                    && let Some(normalized) = normalize_folder_path(&path)
                    && seen.insert(normalized)
                {
                    choices.push((host.clone(), Some(path)));
                }
            }
            choices.push((host, None));
        }
        folder_rank::rank_folder_choices(
            &mut choices,
            &folder_rank::FolderSignals {
                store: &self.sidebar_state.workspace_store,
                active_workspace_id: &self.sidebar_state.active_workspace_id,
                sessions: &inputs,
                current_host: self.active_session_host(),
                current_cwd: self
                    .chat_state
                    .draft_session
                    .as_ref()
                    .and_then(|draft| draft.cwd.as_deref()),
            },
        );
        choices
    }

    pub(crate) fn open_workspace_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_state.rename = None;
        self.open_palette(window, cx);
        self.palette_state.mode = PaletteMode::Workspaces;
    }

    pub(super) fn open_workspace_management_palette(
        &mut self,
        mode: PaletteMode,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = match &mode {
            PaletteMode::PickWorkspaceForFavicon { clear: false } => {
                "Choose workspace to set favicon…"
            }
            PaletteMode::PickWorkspaceForFavicon { clear: true } => {
                "Choose workspace to clear favicon…"
            }
            PaletteMode::PickWorkspaceForFolders => "Choose workspace to manage folders…",
            PaletteMode::ManageWorkspaceFolders { .. } => "Filter folders or type a path to add…",
            PaletteMode::PickWorkspaceForArchive => "Choose workspace to archive…",
            PaletteMode::PickArchivedWorkspaceToRestore => "Choose archived workspace to restore…",
            PaletteMode::PickWorkspaceForDelete => "Choose workspace to delete…",
            PaletteMode::ConfirmDeleteWorkspace { .. } => "Confirm the delete, or Esc to cancel…",
            PaletteMode::AssignSessionGroup { .. } => "Choose a session group…",
            PaletteMode::CreateSessionGroup { .. } => "New group name…",
            _ => unreachable!(),
        };
        self.palette_state.reset();
        self.palette_state.mode = mode;
        self.active_modal = ActiveModal::Palette;
        if let Some(window) = window {
            self.inputs.palette_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.set_placeholder(placeholder, window, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn request_dissolve_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.sidebar_state.active_workspace_id.clone();
        if WorkspaceStore::is_smart_filter_scope(&id, self.sidebar_state.active_workspace_view)
            || !self.sidebar_state.workspace_store.is_real_workspace_id(&id)
        {
            self.notice = Some("Choose a workspace before dissolving it.".into());
            cx.notify();
            return;
        }
        if self.workspace_live_session_keys(&id).is_empty() {
            self.dissolve_workspace(&id, cx);
            return;
        }
        self.open_palette(window, cx);
        self.palette_state.mode = PaletteMode::DissolveWorkspace { workspace_id: id };
        cx.notify();
    }

    pub(crate) fn open_palette_tab_context(
        &mut self,
        session_key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette(window, cx);
        self.palette_state.mode = PaletteMode::TabContext {
            target_session_key: session_key,
        };
    }

    pub(crate) fn open_reminder_picker(
        &mut self,
        target: ReminderTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = match target {
            ReminderTarget::Workspace(id) => {
                let id = if self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&id)
                    .is_some()
                {
                    id
                } else if let Some(key) = self.target_triage_session_key() {
                    self.sidebar_state
                        .workspace_store
                        .effective_workspace_id(&key)
                } else {
                    return;
                };
                ReminderTarget::Workspace(id)
            }
            target => target,
        };
        self.open_palette(window, cx);
        self.palette_state.mode = PaletteMode::Reminder {
            target,
            wake_on_reply: false,
            query_clock: None,
        };
        self.inputs.palette_input.update(cx, |state, cx| {
            state.set_placeholder("Try: 8 am, 3 days, aug 7", window, cx);
        });
    }

    fn ensure_palette_input_subscription(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_state.input_sub.is_some() {
            return;
        }
        let sub = cx.subscribe_in(
            &self.inputs.palette_input,
            window,
            |this, _input, event, window, cx| {
                if this.active_modal != ActiveModal::Palette {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        if let PaletteMode::Reminder { query_clock, .. } =
                            &mut this.palette_state.mode
                        {
                            *query_clock = Some((
                                this.inputs.palette_input.read(cx).value().to_string(),
                                now_unix_ms(),
                            ));
                        }
                        this.palette_state.selected_index = 0;
                        this.palette_state.scroll_handle.scroll_to_item(0);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        this.execute_selected_palette_row(Some(window), cx);
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                }
            },
        );
        self.palette_state.input_sub = Some(sub);
    }

    fn persist_palette_stats_if_enabled(&self) {
        if self.palette_state.persist_to_disk {
            let _ = self.palette_state.stats.save();
        }
    }

    pub(crate) fn build_palette_rows(&self, query: &str, now_ms: i64) -> Vec<PaletteRow> {
        let rank_mode = match &self.palette_state.mode {
            PaletteMode::PickWorkspaceForFavicon { .. } | PaletteMode::PickWorkspaceForFolders => {
                let clear = matches!(
                    self.palette_state.mode,
                    PaletteMode::PickWorkspaceForFavicon { clear: true }
                );
                let query = query.trim().to_lowercase();
                return self
                    .sidebar_state
                    .workspace_store
                    .real_workspaces()
                    .into_iter()
                    .filter(|w| {
                        (!clear || w.favicon.is_some()) && w.name.to_lowercase().contains(&query)
                    })
                    .map(|w| PaletteRow::Workspace {
                        workspace_id: w.id.clone(),
                        view: WorkspaceView::All,
                        name: w.name.clone(),
                        archived: false,
                        match_rank: 0,
                    })
                    .collect();
            }
            PaletteMode::PickWorkspaceForArchive => {
                let query = query.trim().to_lowercase();
                return self
                    .sidebar_state
                    .workspace_store
                    .real_workspaces()
                    .into_iter()
                    .filter(|w| w.name.to_lowercase().contains(&query))
                    .map(|w| PaletteRow::Command {
                        id: format!("pal-ws-archive-pick:{}", w.id),
                        label: format!("Archive {}", w.name),
                        chord: "Workspace".into(),
                        category: PaletteCategory::WorkspacesAndWindows,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::PickArchivedWorkspaceToRestore => {
                let query = query.trim().to_lowercase();
                return self
                    .sidebar_state
                    .workspace_store
                    .archived_workspaces()
                    .into_iter()
                    .filter(|w| w.name.to_lowercase().contains(&query))
                    .map(|w| PaletteRow::Command {
                        id: format!("pal-ws-restore-pick:{}", w.id),
                        label: format!("Restore {}", w.name),
                        chord: "Archived".into(),
                        category: PaletteCategory::WorkspacesAndWindows,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::PickWorkspaceForDelete => {
                let query = query.trim().to_lowercase();
                return self
                    .sidebar_state
                    .workspace_store
                    .real_workspaces()
                    .into_iter()
                    .filter(|w| w.name.to_lowercase().contains(&query))
                    .map(|w| PaletteRow::Command {
                        id: format!("pal-ws-delete-pick:{}", w.id),
                        label: format!("Delete {}", w.name),
                        chord: "Workspace".into(),
                        category: PaletteCategory::WorkspacesAndWindows,
                        destructive: true,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::OpenBrowserSessions => {
                let open = self.all_open_browser_sessions();
                if open.is_empty() {
                    return Vec::new();
                }
                let query = query.trim().to_lowercase();
                let mut rows = Vec::new();
                if query.is_empty() || "close all browser windows".contains(&query) {
                    rows.push(PaletteRow::Command {
                        id: "pal-open-browsers-close-all".into(),
                        label: format!("Close all browser windows ({})", open.len()),
                        chord: "Closes every docked browser across all sessions and windows".into(),
                        category: PaletteCategory::Browser,
                        destructive: true,
                        match_rank: 0,
                        frecency: 0,
                    });
                }
                for (session_key, url) in open {
                    let title = self
                        .find_session_by_key(&session_key)
                        .map(|session| {
                            self.sidebar_state
                                .workspace_store
                                .effective_title(&session_key, &session.title)
                                .to_string()
                        })
                        .unwrap_or_else(|| session_key.clone());
                    let workspace_name = self
                        .sidebar_state
                        .workspace_store
                        .workspace_by_id(
                            &self
                                .sidebar_state
                                .workspace_store
                                .effective_workspace_id(&session_key),
                        )
                        .map(|workspace| workspace.name.clone())
                        .unwrap_or_default();
                    let detail = compact_browser_url(url.as_deref());
                    if !query.is_empty()
                        && !format!("{title} {workspace_name} {session_key} {detail}")
                            .to_lowercase()
                            .contains(&query)
                    {
                        continue;
                    }
                    rows.push(PaletteRow::Command {
                        id: format!("pal-open-browser-session:{session_key}"),
                        label: title,
                        chord: detail,
                        category: PaletteCategory::Browser,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    });
                }
                return rows;
            }
            PaletteMode::ConfirmDeleteWorkspace { workspace_id } => {
                let name = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(workspace_id)
                    .map(|w| w.name.clone())
                    .unwrap_or_else(|| "workspace".into());
                let command = |id: &str, label: String, destructive: bool| PaletteRow::Command {
                    id: id.into(),
                    label,
                    chord: "Enter · Esc cancels".into(),
                    category: PaletteCategory::WorkspacesAndWindows,
                    destructive,
                    match_rank: 0,
                    frecency: 0,
                };
                return vec![
                    command(
                        "pal-ws-delete-confirm",
                        format!("Confirm delete workspace: {name} (moves chats to General)"),
                        true,
                    ),
                    command("pal-ws-delete-cancel", "Cancel".into(), false),
                ];
            }
            PaletteMode::ManageWorkspaceFolders { workspace_id } => {
                let Some(workspace) = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(workspace_id)
                else {
                    return Vec::new();
                };
                let trimmed = query.trim();
                let query = trimmed.to_lowercase();
                let command = |id, label, chord| PaletteRow::Command {
                    id,
                    label,
                    chord,
                    category: PaletteCategory::WorkspacesAndWindows,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                };
                let mut rows = Vec::new();
                if (trimmed.starts_with('/') || trimmed.starts_with("~/"))
                    && let Some(path) = normalize_folder_path(trimmed)
                    && !workspace
                        .folders
                        .iter()
                        .any(|f| f.host.is_none() && f.path == path)
                {
                    rows.push(command(
                        format!("pal-ws-folder-add-custom:{trimmed}"),
                        format!("Add folder rule: {trimmed}"),
                        String::new(),
                    ));
                }
                rows.push(PaletteRow::Header("Attached folders".into()));
                for (index, folder) in workspace.folders.iter().enumerate() {
                    let label = match &folder.host {
                        Some(host) => format!("{} · {host}", folder.path),
                        None => folder.path.clone(),
                    };
                    if label.to_lowercase().contains(&query) {
                        rows.push(command(
                            format!("pal-ws-folder-remove:{index}"),
                            label,
                            "Remove".into(),
                        ));
                    }
                }
                rows.push(PaletteRow::Header("Discovered project folders".into()));
                let mut discovered: Vec<_> = self
                    .session_inputs()
                    .iter()
                    .filter_map(|input| {
                        Some((
                            input.host.to_string(),
                            normalize_folder_path(input.summary.cwd.as_deref()?)?,
                        ))
                    })
                    .chain(
                        self.connection
                            .host_project_dirs
                            .iter()
                            .filter(|(host, _)| {
                                self.connection
                                    .host_txs
                                    .get(*host)
                                    .is_some_and(|tx| !tx.is_closed())
                                    || (self.connection.host_txs.is_empty()
                                        && host.as_str() == self.current_host_label()
                                        && self
                                            .connection
                                            .daemon_tx
                                            .as_ref()
                                            .is_some_and(|tx| !tx.is_closed()))
                            })
                            .flat_map(|(host, dirs)| {
                                dirs.iter().filter_map(move |path| {
                                    Some((host.clone(), normalize_folder_path(path)?))
                                })
                            }),
                    )
                    .collect();
                discovered.sort();
                discovered.dedup();
                for (host, path) in discovered {
                    let label = format!("{path} · {host}");
                    if workspace.folders.iter().any(|f| {
                        f.path == path && (f.host.is_none() || f.host.as_ref() == Some(&host))
                    }) || !label.to_lowercase().contains(&query)
                    {
                        continue;
                    }
                    let id = format!(
                        "pal-ws-folder-add-discovered:{}",
                        serde_json::to_string(&(&host, &path)).unwrap()
                    );
                    rows.push(command(id, label, "Add".into()));
                }
                return rows;
            }
            PaletteMode::DraftProjectPicker { scope } => {
                return self.build_draft_project_picker_rows(scope, query);
            }
            PaletteMode::DraftCloneTarget { repo, .. } => {
                return self.build_draft_clone_target_rows(repo, query);
            }
            PaletteMode::ProviderPicker => {
                return self.provider_picker_rows(query);
            }
            PaletteMode::PermissionPicker => {
                let query = query.trim().to_lowercase();
                let active = self.composer_effective_permission();
                let full_access_disabled = self.composer_full_access_disabled();
                return PERMISSION_CHOICES
                    .into_iter()
                    .filter(|(_, _, permission, _)| !full_access_disabled || permission.is_some())
                    .filter(|(_, label, _, description)| {
                        format!("{label} {description}")
                            .to_lowercase()
                            .contains(&query)
                    })
                    .map(|(id, label, permission, description)| PaletteRow::Command {
                        id: id.into(),
                        label: format!("{label} — {description}"),
                        chord: if active == permission { "Active" } else { "" }.into(),
                        category: PaletteCategory::Sessions,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::ProactivePicker { session_key } => {
                return self.proactive_picker_rows(session_key, query);
            }
            PaletteMode::ShellKillConfirm { .. } => {
                return [
                    ("pal-shell-kill-confirm", "End shell permanently", true),
                    ("pal-shell-kill-cancel", "Cancel", false),
                ]
                .into_iter()
                .map(|(id, label, destructive)| PaletteRow::Command {
                    id: id.into(),
                    label: label.into(),
                    chord: "Enter · Esc cancels".into(),
                    category: PaletteCategory::Sessions,
                    destructive,
                    match_rank: 0,
                    frecency: 0,
                })
                .collect();
            }
            PaletteMode::ServerShells => {
                let query = query.trim().to_lowercase();
                return self
                    .session_inputs()
                    .into_iter()
                    .filter(|input| {
                        input.summary.agent == AgentKind::Shell
                            && (!input.summary.archived || input.summary.shell_attached.is_some())
                            && self.tx_for_host(input.host).is_some()
                    })
                    .filter_map(|input| {
                        let shell = input.summary;
                        let title = self
                            .sidebar_state
                            .workspace_store
                            .effective_title(&input.key, &shell.title);
                        let preview = shell
                            .last_assistant_preview
                            .clone()
                            .or_else(|| shell.cwd.clone())
                            .unwrap_or_default();
                        let attached = match shell.shell_attached {
                            Some(true) => "Active",
                            Some(false) => "Background",
                            None => "Live",
                        };
                        let title = format!("{title} · {}", shell.id);
                        let host = format!("{} · {attached}", input.host);
                        if !format!("{title} {host} {preview}")
                            .to_lowercase()
                            .contains(&query)
                        {
                            return None;
                        }
                        Some(PaletteRow::Session {
                            session_key: input.key,
                            title,
                            agent: AgentKind::Shell,
                            cwd: Some(preview),
                            workspace_name: host,
                            match_rank: 0,
                            frecency: 0,
                        })
                    })
                    .collect();
            }
            PaletteMode::DissolveWorkspace { .. } => {
                return vec![PaletteRow::Command {
                    id: "workspace.dissolve.confirm".into(),
                    label: "Dissolve workspace and stop agents".into(),
                    chord: "Enter · Esc cancels".into(),
                    category: PaletteCategory::WorkspacesAndWindows,
                    destructive: true,
                    match_rank: 0,
                    frecency: 0,
                }];
            }
            PaletteMode::MoveSessionToWorkspace { session_key } => {
                let query = query.trim().to_lowercase();
                let store = &self.sidebar_state.workspace_store;
                let current_ws = store.effective_workspace_id(session_key);
                return store
                    .visible_workspaces(now_ms)
                    .into_iter()
                    .filter(|ws| query.is_empty() || ws.name.to_lowercase().contains(&query))
                    .map(|ws| PaletteRow::Command {
                        id: format!("pal-move-ws-target:{}", ws.id),
                        label: format!("Move to {}", ws.name),
                        chord: if ws.id == current_ws {
                            "Current".into()
                        } else {
                            String::new()
                        },
                        category: PaletteCategory::WorkspacesAndWindows,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::AssignSessionGroup { session_key } => {
                let store = &self.sidebar_state.workspace_store;
                let workspace_id = store.effective_workspace_id(session_key);
                let current_group = store
                    .session_meta
                    .get(session_key)
                    .and_then(|meta| meta.group_id.as_deref());
                let query = query.trim().to_lowercase();
                let mut groups: Vec<_> = store
                    .groups
                    .iter()
                    .filter(|group| group.workspace_id == workspace_id)
                    .collect();
                groups.sort_by_key(|group| group.position);
                let mut rows: Vec<_> = groups
                    .into_iter()
                    .filter(|group| group.name.to_lowercase().contains(&query))
                    .map(|group| PaletteRow::Command {
                        id: format!("pal-group-target:{}", group.id),
                        label: group.name.clone(),
                        chord: if current_group == Some(group.id.as_str()) {
                            "Current".into()
                        } else {
                            String::new()
                        },
                        category: PaletteCategory::SidebarAndTabs,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
                for (id, label) in [
                    ("pal-group-create", "Create new group..."),
                    ("pal-group-remove", "Remove from group"),
                ] {
                    if (id != "pal-group-remove" || current_group.is_some())
                        && label.to_lowercase().contains(&query)
                    {
                        rows.push(PaletteRow::Command {
                            id: id.into(),
                            label: label.into(),
                            chord: String::new(),
                            category: PaletteCategory::SidebarAndTabs,
                            destructive: false,
                            match_rank: 0,
                            frecency: 0,
                        });
                    }
                }
                return rows;
            }
            PaletteMode::CreateSessionGroup { .. } => {
                let name = query.trim();
                return vec![PaletteRow::Command {
                    id: if name.is_empty() {
                        "pal-group-name-hint"
                    } else {
                        "pal-group-create-confirm"
                    }
                    .into(),
                    label: if name.is_empty() {
                        "Type a group name…".into()
                    } else {
                        format!("Create group “{name}”")
                    },
                    chord: String::new(),
                    category: PaletteCategory::SidebarAndTabs,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                }];
            }
            PaletteMode::RenameGroupPicker { workspace_id } => {
                let query = query.trim().to_lowercase();
                return self
                    .sidebar_state
                    .workspace_store
                    .groups
                    .iter()
                    .filter(|group| &group.workspace_id == workspace_id)
                    .filter(|group| group.name.to_lowercase().contains(&query))
                    .map(|group| PaletteRow::Command {
                        id: format!("pal-rename-group-pick:{}", group.id),
                        label: format!("Rename {}", group.name),
                        chord: "Group".into(),
                        category: PaletteCategory::SidebarAndTabs,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::RenameGroup { group_id } => {
                let exists = self
                    .sidebar_state
                    .workspace_store
                    .groups
                    .iter()
                    .any(|group| &group.id == group_id);
                let trimmed = query.trim();
                return vec![PaletteRow::Command {
                    id: if exists && !trimmed.is_empty() {
                        "pal-group-rename-confirm".into()
                    } else {
                        "pal-group-rename-hint".into()
                    },
                    label: if !exists {
                        "Group no longer exists".into()
                    } else if trimmed.is_empty() {
                        "Type a new group name…".into()
                    } else {
                        format!("Rename group to “{trimmed}”")
                    },
                    chord: String::new(),
                    category: PaletteCategory::SidebarAndTabs,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                }];
            }
            PaletteMode::RenameWorkspacePicker => {
                let query = query.trim().to_lowercase();
                return self
                    .sidebar_state
                    .workspace_store
                    .renamable_workspaces()
                    .into_iter()
                    .filter(|ws| query.is_empty() || ws.name.to_lowercase().contains(&query))
                    .map(|ws| PaletteRow::Command {
                        id: format!("pal-rename-ws-pick:{}", ws.id),
                        label: format!("Rename {}", ws.name),
                        chord: "Workspace".into(),
                        category: PaletteCategory::WorkspacesAndWindows,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::RenameWorkspace { workspace_id } => {
                let hint = |id: &str, label: String| PaletteRow::Command {
                    id: id.into(),
                    label,
                    chord: String::new(),
                    category: PaletteCategory::WorkspacesAndWindows,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                };
                let Some(current) = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(workspace_id)
                    .map(|ws| ws.name.clone())
                else {
                    return vec![hint(
                        "pal-ws-rename-hint",
                        "Workspace no longer exists".into(),
                    )];
                };
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    return vec![hint(
                        "pal-ws-rename-hint",
                        "Type a new workspace name…".into(),
                    )];
                }
                if trimmed.eq_ignore_ascii_case(RESERVED_OTHER_NAME) {
                    return vec![hint(
                        "pal-ws-rename-hint",
                        "“Other” is a reserved workspace name".into(),
                    )];
                }
                return vec![PaletteRow::Command {
                    id: "pal-ws-rename-confirm".into(),
                    label: format!("Rename workspace to “{trimmed}”"),
                    chord: format!("was {current}"),
                    category: PaletteCategory::WorkspacesAndWindows,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                }];
            }
            PaletteMode::HostPicker(picker) => {
                let query = query.trim().to_lowercase();
                let active = self.active_session_host();
                return picker
                    .hosts
                    .iter()
                    .enumerate()
                    .filter(|(_, host)| host.to_lowercase().contains(&query))
                    .map(|(idx, host)| PaletteRow::Command {
                        id: format!("pal-spawn-host-{idx}"),
                        label: host.clone(),
                        chord: if host == active {
                            "Current".into()
                        } else {
                            String::new()
                        },
                        category: PaletteCategory::Sessions,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .collect();
            }
            PaletteMode::DirectoryPicker(picker) => {
                let raw = query.trim();
                let query = raw.to_lowercase();
                return picker
                    .directories
                    .iter()
                    .enumerate()
                    .filter(|(_, cwd)| cwd.to_lowercase().contains(&query))
                    .map(|(idx, cwd)| PaletteRow::Command {
                        id: format!("pal-spawn-directory-{idx}"),
                        label: cwd.clone(),
                        chord: String::new(),
                        category: PaletteCategory::Sessions,
                        destructive: false,
                        match_rank: 0,
                        frecency: 0,
                    })
                    .chain(self.directory_picker_create_rows(raw, &picker.host, &picker.directories))
                    .collect();
            }
            PaletteMode::Reminder {
                target,
                query_clock,
                ..
            } => {
                let clear = match target {
                    ReminderTarget::Sessions(_) => "Move to Inbox",
                    ReminderTarget::Workspace(_) => "Wake workspace",
                };
                // General and the system views only take a timed snooze.
                let indefinite = match target {
                    ReminderTarget::Sessions(_) => Some(false),
                    ReminderTarget::Workspace(id) => self
                        .sidebar_state
                        .workspace_store
                        .is_real_workspace_id(id)
                        .then_some(true),
                };
                let Some(now) = chrono::DateTime::from_timestamp_millis(now_ms)
                    .map(|now| now.with_timezone(&chrono::Local))
                else {
                    return Vec::new();
                };
                let command = |id: String, label: String, chord: String| PaletteRow::Command {
                    id,
                    label,
                    chord,
                    category: PaletteCategory::Sessions,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                };
                let timed = HIBERNATE_PRESETS.iter().filter_map(|(id, label)| {
                    let resolved = parse_hibernate_query(label, now)?;
                    Some(command((*id).into(), (*label).into(), resolved.preview))
                });
                let until_woken = command(
                    HIBERNATE_INDEFINITE_ID.into(),
                    "Until I wake it".into(),
                    String::new(),
                );
                let clear = command("pal-reminder-4".into(), clear.into(), String::new());
                // A workspace leads with Until I wake it; a chat keeps Enter on 15 minutes.
                let presets: Vec<_> = match indefinite {
                    Some(true) => std::iter::once(until_woken)
                        .chain(timed)
                        .chain(std::iter::once(clear))
                        .collect(),
                    Some(false) => timed
                        .chain([until_woken, clear])
                        .collect(),
                    None => timed.chain(std::iter::once(clear)).collect(),
                };
                // Anchor relative input to its edit, so Enter confirms the displayed timestamp.
                let query_now = query_clock
                    .as_ref()
                    .filter(|(text, _)| text == query)
                    .and_then(|(_, timestamp)| chrono::DateTime::from_timestamp_millis(*timestamp))
                    .map(|time| time.with_timezone(&chrono::Local))
                    .unwrap_or(now);
                let query = query.trim().to_lowercase();
                if query.is_empty() {
                    return presets;
                }
                let mut rows = Vec::new();
                if let Some(m) = parse_hibernate_query(&query, query_now) {
                    rows.push(command(
                        format!("pal-reminder-custom:{}", m.timestamp_ms),
                        m.label,
                        m.preview,
                    ));
                }
                rows.extend(
                    presets
                        .iter()
                        .filter(|row| {
                            let PaletteRow::Command { label, id, .. } = row else {
                                return false;
                            };
                            label.to_lowercase().contains(&query)
                                || (id == "pal-reminder-4" && query == "unsnooze")
                        })
                        .cloned(),
                );
                return if rows.is_empty() { presets } else { rows };
            }
            PaletteMode::Global => multibot_core::workspaces::PaletteMode::Global,
            PaletteMode::Workspaces => multibot_core::workspaces::PaletteMode::Workspaces,
            PaletteMode::TabContext { target_session_key } => {
                multibot_core::workspaces::PaletteMode::TabContext {
                    target_session_key: target_session_key.clone(),
                }
            }
        };
        let inputs = self.navigable_session_inputs();
        let commands = self.build_palette_command_catalog(now_ms);
        let current_key = self.active_sidebar_item_key();

        rank_palette(
            &self.sidebar_state.workspace_store,
            &self.palette_state.stats,
            &inputs,
            &commands,
            query,
            &rank_mode,
            current_key.as_deref(),
            self.sidebar_state.previous_session_key.as_deref(),
            now_ms,
        )
    }

    /// Index of `id` inside the ordered real-workspace list.
    pub(crate) fn workspace_order_index(&self, id: &str) -> Option<usize> {
        self.sidebar_state
            .workspace_store
            .real_workspaces()
            .iter()
            .position(|w| w.id == id)
    }

    /// Moves a workspace by `delta` in the real-workspace order, persisting the result.
    pub(crate) fn move_workspace_by(
        &mut self,
        id: &str,
        delta: isize,
        cx: &mut Context<Self>,
    ) -> bool {
        let moved = self.sidebar_state.workspace_store.move_workspace(id, delta);
        self.finish_workspace_move(moved, cx)
    }

    /// Moves any entry of the unified split and switcher order (`Frequent`, `All`,
    /// `Favorites`, `General` or a workspace) by `delta` (Settings `Alt+Up` / `Alt+Down`).
    pub(crate) fn move_ordered_workspace_by(
        &mut self,
        id: &str,
        delta: isize,
        cx: &mut Context<Self>,
    ) -> bool {
        let moved = self
            .sidebar_state
            .workspace_store
            .move_ordered_workspace(id, delta, now_unix_ms());
        self.finish_workspace_move(Ok(moved), cx)
    }

    /// Moves any entry of the unified order to `target` (Settings drag and drop).
    pub(crate) fn move_ordered_workspace_to(
        &mut self,
        id: &str,
        target: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let moved = self
            .sidebar_state
            .workspace_store
            .move_ordered_workspace_to(id, target, now_unix_ms());
        self.finish_workspace_move(Ok(moved), cx)
    }

    fn finish_workspace_move(
        &mut self,
        moved: Result<bool, multibot_core::workspaces::WorkspaceError>,
        cx: &mut Context<Self>,
    ) -> bool {
        match moved {
            Ok(true) => {
                self.sidebar_state.rename = None;
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
                cx.notify();
                true
            }
            Ok(false) => false,
            Err(error) => {
                self.notice = Some(error.to_string());
                cx.notify();
                false
            }
        }
    }

    fn scroll_palette_to_selected(&self, rows: &[PaletteRow]) {
        let mut selectable_idx = 0usize;
        for (raw_idx, row) in rows.iter().enumerate() {
            if !matches!(row, PaletteRow::Header(_)) {
                if selectable_idx == self.palette_state.selected_index {
                    self.palette_state.scroll_handle.scroll_to_item(raw_idx);
                    return;
                }
                selectable_idx += 1;
            }
        }
    }

    fn execute_selected_palette_row(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        // Enter reaches here by key down, input action and input event; once the first one
        // ran a row and closed the palette, the others must not run a row of a new list.
        if self.active_modal != ActiveModal::Palette {
            return;
        }
        let query = self.inputs.palette_input.read(cx).value().to_string();
        let now = now_unix_ms();
        let rows = self.build_palette_rows(&query, now);
        let selectable: Vec<PaletteRow> = rows
            .into_iter()
            .filter(|r| !matches!(r, PaletteRow::Header(_)))
            .collect();
        if selectable.is_empty() {
            return;
        }
        let idx = self.palette_state.selected_index.min(selectable.len() - 1);
        let chosen = selectable[idx].clone();
        self.execute_palette_row(chosen, now, window, cx);
    }

    fn palette_move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let query = self.inputs.palette_input.read(cx).value().to_string();
        let now = now_unix_ms();
        let rows = self.build_palette_rows(&query, now);
        let selectable_count = rows
            .iter()
            .filter(|r| !matches!(r, PaletteRow::Header(_)))
            .count();
        if delta < 0 {
            self.palette_state.selected_index = self
                .palette_state
                .selected_index
                .min(selectable_count.saturating_sub(1))
                .saturating_sub((-delta) as usize);
            self.scroll_palette_to_selected(&rows);
        } else if delta > 0 && selectable_count > 0 {
            let max_idx = selectable_count - 1;
            self.palette_state.selected_index = self
                .palette_state
                .selected_index
                .min(max_idx)
                .saturating_add(delta as usize)
                .min(max_idx);
            self.scroll_palette_to_selected(&rows);
        }
        cx.notify();
    }

    fn palette_try_exit_submenu(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let query = self.inputs.palette_input.read(cx).value().to_string();
        if query.is_empty() {
            if matches!(self.palette_state.mode, PaletteMode::DraftCloneTarget { .. }) {
                return self.return_from_draft_clone_target(window, cx);
            }
            let next = match &self.palette_state.mode {
                PaletteMode::Global => return false,
                // Free-text prompt modes stay open on an empty query so the user can
                // clear the whole value (including a prefilled name) and type a new one.
                // The Ctrl+T launcher stays open too: it is its own entry point, not a
                // submenu of the global palette. Escape still closes the palette.
                PaletteMode::CreateSessionGroup { .. }
                | PaletteMode::RenameGroup { .. }
                | PaletteMode::RenameWorkspace { .. }
                | PaletteMode::Reminder { .. }
                | PaletteMode::ProactivePicker { .. }
                | PaletteMode::DraftProjectPicker { .. } => return false,
                PaletteMode::ShellKillConfirm { .. } => PaletteMode::ServerShells,
                PaletteMode::ManageWorkspaceFolders { .. } => PaletteMode::PickWorkspaceForFolders,
                PaletteMode::DraftCloneTarget { .. } => unreachable!(),
                PaletteMode::PickWorkspaceForFavicon { .. }
                | PaletteMode::PickWorkspaceForFolders
                | PaletteMode::Workspaces
                | PaletteMode::TabContext { .. }
                | PaletteMode::ProviderPicker
                | PaletteMode::PermissionPicker
                | PaletteMode::ServerShells
                | PaletteMode::DissolveWorkspace { .. }
                | PaletteMode::MoveSessionToWorkspace { .. }
                | PaletteMode::AssignSessionGroup { .. }
                | PaletteMode::RenameGroupPicker { .. }
                | PaletteMode::RenameWorkspacePicker
                | PaletteMode::PickWorkspaceForArchive
                | PaletteMode::PickArchivedWorkspaceToRestore
                | PaletteMode::PickWorkspaceForDelete
                | PaletteMode::OpenBrowserSessions
                | PaletteMode::ConfirmDeleteWorkspace { .. }
                | PaletteMode::HostPicker(_)
                | PaletteMode::DirectoryPicker(_) => PaletteMode::Global,
            };
            if matches!(
                next,
                PaletteMode::PickWorkspaceForFolders | PaletteMode::AssignSessionGroup { .. }
            ) {
                self.open_workspace_management_palette(next, window, cx);
                return true;
            }
            let back_to_global = matches!(next, PaletteMode::Global);
            self.palette_state.reset();
            self.palette_state.mode = next;
            if back_to_global && let Some(window) = window {
                self.inputs.palette_input.update(cx, |input, cx| {
                    input.set_placeholder("Search sessions and commands...", window, cx);
                });
            }
            cx.notify();
            return true;
        }
        false
    }

    fn handle_palette_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.table_modal_state.is_open() {
            self.table_modal_state.close();
            self.focus_active_surface_default(window, cx);
            cx.notify();
            return;
        }
        if self.return_from_draft_clone_target(Some(window), cx) {
            return;
        }
        self.close_palette();
        self.focus_active_surface_default(window, cx);
        cx.notify();
    }

    fn handle_palette_capture_keydown(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.to_ascii_lowercase();
        if self.table_modal_state.is_open() {
            if key == "escape" {
                self.table_modal_state.close();
                self.focus_active_surface_default(window, cx);
                cx.stop_propagation();
                cx.notify();
            } else {
                cx.stop_propagation();
                window.prevent_default();
            }
            return;
        }

        if key == "tab"
            && !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.platform
        {
            if matches!(self.palette_state.mode, PaletteMode::Reminder { .. }) {
                self.palette_state.mode.toggle_wake_on_reply();
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                return;
            }
            if let PaletteMode::DraftProjectPicker { scope } = &self.palette_state.mode {
                let hosts = self.connected_project_hosts();
                let next =
                    launcher::cycle_launcher_scope(scope, &hosts, ev.keystroke.modifiers.shift);
                self.set_draft_launcher_scope(next, window, cx);
                cx.stop_propagation();
                window.prevent_default();
                return;
            }
        }
        match key.as_str() {
            "up" => {
                self.palette_move_selection(-1, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.palette_move_selection(1, cx);
                cx.stop_propagation();
            }
            "enter" => {
                self.execute_selected_palette_row(Some(window), cx);
                cx.stop_propagation();
            }
            "escape" => {
                self.handle_palette_escape(window, cx);
                cx.stop_propagation();
            }
            "backspace" if self.palette_try_exit_submenu(Some(window), cx) => {
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Left docking placement for the palette when a right-hand native pane (Computer
    /// View or docked Browser) is mounted on the Chat surface. `None` keeps the palette
    /// centered across the window.
    fn palette_dock_placement(&self) -> Option<(f32, f32)> {
        if self.main_surface != MainSurface::Chat {
            return None;
        }
        let computer_open = self.computer.is_open();
        #[cfg(any(windows, test))]
        let browser_open = self.browser.is_open();
        #[cfg(not(any(windows, test)))]
        let browser_open = false;
        if !computer_open && !browser_open {
            return None;
        }

        let mut left_edge: Option<f32> = None;
        if computer_open && let Some(bounds) = self.computer_split.container_bounds {
            let handle = crate::computer_view::COMPUTER_SPLIT_HANDLE_WIDTH_PX;
            let width = (bounds.size.width.as_f32() - handle).max(0.0);
            let pane_width = width * multibot_core::browser_pane::clamp_split_ratio(
                self.computer_split.ratio,
                width,
            );
            left_edge = Some((bounds.right().as_f32() - pane_width - handle).max(0.0));
        }
        #[cfg(any(windows, test))]
        if browser_open && let Some(bounds) = self.browser.split_container_bounds {
            let handle = PALETTE_BROWSER_SPLIT_HANDLE_WIDTH_PX;
            let width = (bounds.size.width.as_f32() - handle).max(0.0);
            let pane_width = width * multibot_core::browser_pane::clamp_split_ratio(
                self.browser.model.split_ratio,
                width,
            );
            let edge = (bounds.right().as_f32() - pane_width - handle).max(0.0);
            left_edge = Some(left_edge.map_or(edge, |current| current.min(edge)));
        }

        let right_edge = left_edge.or_else(|| {
            let panel_right = self.chat_state.panel_bounds.right().as_f32();
            (panel_right > 0.0).then_some(panel_right)
        });
        Some(palette_left_dock_layout(right_edge))
    }

    pub(crate) fn render_palette_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.inputs.palette_input.read(cx).value().to_string();
        let now = now_unix_ms();
        let rows = self.build_palette_rows(&query, now);
        let selectable_total = rows
            .iter()
            .filter(|r| !matches!(r, PaletteRow::Header(_)))
            .count();
        let clamped_selected = if selectable_total == 0 {
            0
        } else {
            self.palette_state.selected_index.min(selectable_total - 1)
        };

        // Direct scrollable container so `scroll_handle.scroll_to_item(raw_idx)` aligns 1:1 with `rows`
        let mut list = v_flex()
            .id("palette-list-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.palette_state.scroll_handle)
            .gap_1()
            .p_2();
        let mut selectable_idx = 0usize;
        let mut session_el_counter = 0usize;
        let mut ws_el_counter = 0usize;

        let is_draft_launcher = matches!(
            self.palette_state.mode,
            PaletteMode::DraftProjectPicker { .. } | PaletteMode::DraftCloneTarget { .. }
        );
        let draft_scope = match &self.palette_state.mode {
            PaletteMode::DraftProjectPicker { scope } => Some(scope.clone()),
            _ => None,
        };
        let show_launcher_footer = is_draft_launcher && self.chat_state.draft_session.is_some();

        if rows.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_4()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(if is_draft_launcher {
                        "No matching folders or GitHub repos."
                    } else {
                        "No matching sessions, commands, or workspaces."
                    }),
            );
        } else {
            for row in rows {
                match row {
                    PaletteRow::Header(title) => {
                        list = list.child(
                            div()
                                .px_3()
                                .pt_1p5()
                                .pb_0p5()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_muted())
                                .child(title.clone().test_text(title)),
                        );
                    }
                    PaletteRow::Session {
                        ref session_key,
                        ref title,
                        ref workspace_name,
                        ..
                    } => {
                        let is_selected = selectable_idx == clamped_selected;
                        selectable_idx += 1;
                        let s_idx = session_el_counter;
                        session_el_counter += 1;
                        let row_clone = row.clone();
                        let title_owned = title.clone();
                        let ws_owned = workspace_name.clone();
                        let shell_key = session_key.clone();
                        let shell_preview = match &row {
                            PaletteRow::Session { cwd, .. } => cwd.clone().unwrap_or_default(),
                            _ => String::new(),
                        };

                        list = list.child(
                            div()
                                .id(SharedString::from(format!("pal-sess-{s_idx}")))
                                .role(Role::Button)
                                .test_support()
                                .px_3()
                                .py_2()
                                .rounded(RADIUS_ROW)
                                .bg(if is_selected {
                                    theme::bg_active_row()
                                } else {
                                    theme::bg_surface()
                                })
                                .hover(|s| s.bg(theme::bg_hover()))
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.execute_palette_row(
                                        row_clone.clone(),
                                        now_unix_ms(),
                                        Some(window),
                                        cx,
                                    );
                                }))
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(theme::text_primary())
                                                        .truncate()
                                                        .child(
                                                            title_owned
                                                                .clone()
                                                                .test_text(title_owned),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded(RADIUS_CHIP)
                                                .bg(theme::bg_hover())
                                                .text_xs()
                                                .text_color(theme::text_muted())
                                                .child(ws_owned),
                                        )
                                        .when(
                                            matches!(
                                                self.palette_state.mode,
                                                PaletteMode::ServerShells
                                            ),
                                            |el| {
                                                el.child(
                                                    Button::new(format!("pal-shell-end-{s_idx}"))
                                                        .small()
                                                        .icon(lucide_icon(
                                                            icons::SQUARE_FILLED,
                                                            12.0,
                                                        ))
                                                        .accessibility_label("End shell")
                                                        .tooltip("Kill shell")
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                cx.stop_propagation();
                                                                this.palette_state.mode =
                                                                    PaletteMode::ShellKillConfirm {
                                                                        target: shell_key.clone(),
                                                                    };
                                                                this.palette_state.selected_index =
                                                                    0;
                                                                this.inputs.palette_input.update(
                                                                    cx,
                                                                    |input, cx| {
                                                                        input.set_value(
                                                                            "", window, cx,
                                                                        );
                                                                        input.focus(window, cx);
                                                                    },
                                                                );
                                                                cx.notify();
                                                            },
                                                        )),
                                                )
                                            },
                                        ),
                                )
                                .when(
                                    matches!(self.palette_state.mode, PaletteMode::ServerShells),
                                    |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_muted())
                                                .child(shell_preview),
                                        )
                                    },
                                ),
                        );
                    }
                    PaletteRow::Command {
                        ref id,
                        ref label,
                        ref chord,
                        destructive,
                        ..
                    } => {
                        let is_selected = selectable_idx == clamped_selected;
                        selectable_idx += 1;
                        let row_clone = row.clone();
                        let el_id = SharedString::from(id.clone());
                        let label_owned = label.clone();
                        let chord_owned = chord.clone();

                        list = list.child(
                            div()
                                .id(el_id)
                                .role(Role::Button)
                                .test_support()
                                .px_3()
                                .py_2()
                                .rounded(RADIUS_ROW)
                                .bg(if is_selected {
                                    theme::bg_active_row()
                                } else {
                                    theme::bg_surface()
                                })
                                .hover(|s| s.bg(theme::bg_hover()))
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.execute_palette_row(
                                        row_clone.clone(),
                                        now_unix_ms(),
                                        Some(window),
                                        cx,
                                    );
                                }))
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .gap_2()
                                        .when(is_draft_launcher, |el| {
                                            el.flex_col().items_start().gap_1()
                                        })
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(if destructive {
                                                            theme::accent_amber()
                                                        } else {
                                                            theme::text_primary()
                                                        })
                                                        .truncate()
                                                        .child(
                                                            label_owned
                                                                .clone()
                                                                .test_text(label_owned),
                                                        ),
                                                ),
                                        )
                                        .when(!chord_owned.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .when(!is_draft_launcher, |el| {
                                                        el.px_2()
                                                            .py_0p5()
                                                            .rounded(RADIUS_CHIP)
                                                            .bg(theme::bg_hover())
                                                    })
                                                    .text_xs()
                                                    .text_color(theme::text_muted())
                                                    .when(is_draft_launcher, |el| {
                                                        el.w_full().min_w_0().truncate()
                                                    })
                                                    .when(
                                                        matches!(
                                                            self.palette_state.mode,
                                                            PaletteMode::OpenBrowserSessions
                                                        ),
                                                        |el| el.min_w_0().truncate(),
                                                    )
                                                    .child(chord_owned),
                                            )
                                        }),
                                ),
                        );
                    }
                    PaletteRow::Workspace {
                        ref name, archived, ..
                    } => {
                        let is_selected = selectable_idx == clamped_selected;
                        selectable_idx += 1;
                        let w_idx = ws_el_counter;
                        ws_el_counter += 1;
                        let row_clone = row.clone();
                        let name_owned = name.clone();

                        list = list.child(
                            div()
                                .id(SharedString::from(format!("pal-ws-{w_idx}")))
                                .role(Role::Button)
                                .test_support()
                                .px_3()
                                .py_2()
                                .rounded(RADIUS_ROW)
                                .bg(if is_selected {
                                    theme::bg_active_row()
                                } else {
                                    theme::bg_surface()
                                })
                                .hover(|s| s.bg(theme::bg_hover()))
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.execute_palette_row(
                                        row_clone.clone(),
                                        now_unix_ms(),
                                        Some(window),
                                        cx,
                                    );
                                }))
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_2()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(theme::text_primary())
                                                        .truncate()
                                                        .child(
                                                            name_owned
                                                                .clone()
                                                                .test_text(name_owned),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded(RADIUS_CHIP)
                                                .bg(theme::bg_hover())
                                                .text_xs()
                                                .text_color(theme::text_muted())
                                                .child(if archived {
                                                    "Archived Workspace"
                                                } else {
                                                    "Workspace"
                                                }),
                                        ),
                                ),
                        );
                    }
                }
            }
        }

        let hibernate = matches!(self.palette_state.mode, PaletteMode::Reminder { .. });
        let (title, hint): (String, &str) = match &self.palette_state.mode {
            PaletteMode::PermissionPicker => {
                ("Permission mode".into(), "Up/Down · Enter · Backspace")
            }
            PaletteMode::ProactivePicker { session_key } => (
                match self.proactive_config(session_key) {
                    Some(config) => format!("Proactive mode · On ({})", config.cadence_label()),
                    None => "Proactive mode".into(),
                },
                "Type optional goal · Enter · Esc",
            ),
            PaletteMode::ProviderPicker => (
                "Switch provider / harness".into(),
                "Up/Down · Enter · Backspace",
            ),
            PaletteMode::ShellKillConfirm { .. } => (
                "End server shell permanently? Running work will stop.".into(),
                "Enter · Esc",
            ),
            PaletteMode::ServerShells => ("Server shells".into(), "Enter to attach · End to kill"),
            PaletteMode::DissolveWorkspace { workspace_id: id } => {
                let name = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(id)
                    .map(|w| w.name.as_str())
                    .unwrap_or("workspace");
                (
                    format!(
                        "Dissolve {name}? Stop {} live agents; keep chat logs.",
                        self.workspace_live_session_keys(id).len()
                    ),
                    "Enter · Esc",
                )
            }
            PaletteMode::DraftProjectPicker { .. } => (
                "Choose project or GitHub repo".into(),
                "Tab scope · Enter · Esc",
            ),
            PaletteMode::DraftCloneTarget { repo, .. } => {
                (repo.name_with_owner.clone(), "Enter · Esc back")
            }
            PaletteMode::MoveSessionToWorkspace { session_key } => {
                let title = self
                    .find_session_by_key(session_key)
                    .map(|s| {
                        self.sidebar_state
                            .workspace_store
                            .effective_title(session_key, &s.title)
                            .to_string()
                    })
                    .unwrap_or_else(|| session_key.to_string());
                (
                    format!("Move {title} to workspace"),
                    "Up/Down · Enter · Backspace",
                )
            }
            PaletteMode::AssignSessionGroup { session_key }
            | PaletteMode::CreateSessionGroup { session_key } => {
                let workspace_id = self
                    .sidebar_state
                    .workspace_store
                    .effective_workspace_id(session_key);
                let workspace_name = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&workspace_id)
                    .map(|ws| ws.name.as_str())
                    .unwrap_or("workspace");
                let (action, hint) = if matches!(
                    self.palette_state.mode,
                    PaletteMode::CreateSessionGroup { .. }
                ) {
                    ("Create group", "Enter to create · Esc")
                } else {
                    ("Session group", "Up/Down · Enter · Backspace")
                };
                (format!("{action}: {workspace_name}"), hint)
            }
            PaletteMode::RenameGroupPicker { .. } => {
                ("Choose group to rename".into(), "Up/Down · Enter · Esc")
            }
            PaletteMode::RenameGroup { .. } => ("Rename group".into(), "Enter to rename · Esc"),
            PaletteMode::RenameWorkspacePicker => {
                ("Rename workspace".into(), "Up/Down · Enter · Backspace")
            }
            PaletteMode::RenameWorkspace { workspace_id } => {
                let current = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(workspace_id)
                    .map(|ws| ws.name.clone())
                    .unwrap_or_else(|| "workspace".into());
                (
                    format!("Rename workspace: {current}"),
                    "Enter to rename · Esc",
                )
            }
            PaletteMode::HostPicker(picker) => (
                format!("Choose server for new {} session", picker.agent.label()),
                "Up/Down · Enter · Backspace",
            ),
            PaletteMode::DirectoryPicker(picker) => (
                format!("New {} session directory", picker.agent.label()),
                "Up/Down · Enter · Backspace",
            ),
            PaletteMode::Reminder {
                target: ReminderTarget::Sessions(keys),
                ..
            } => (
                if keys.len() > 1 {
                    format!("Hibernate {} chats", keys.len())
                } else {
                    "Hibernate".into()
                },
                "Tab toggles · Up/Down · Enter",
            ),
            PaletteMode::Reminder {
                target: ReminderTarget::Workspace(_),
                ..
            } => ("Hibernate workspace".into(), "Tab toggles · Up/Down · Enter"),
            PaletteMode::PickWorkspaceForFavicon { clear } => (
                if *clear {
                    "Clear workspace favicon".into()
                } else {
                    "Set workspace favicon".into()
                },
                "Up/Down · Enter · Backspace",
            ),
            PaletteMode::PickWorkspaceForFolders => {
                ("Workspace folders".into(), "Up/Down · Enter · Backspace")
            }
            PaletteMode::ManageWorkspaceFolders { workspace_id } => (
                format!(
                    "Folders for {}",
                    self.sidebar_state
                        .workspace_store
                        .workspace_by_id(workspace_id)
                        .map(|w| w.name.as_str())
                        .unwrap_or("workspace")
                ),
                "Up/Down · Enter · Backspace",
            ),
            PaletteMode::PickWorkspaceForArchive => {
                ("Archive workspace".into(), "Up/Down · Enter · Backspace")
            }
            PaletteMode::PickArchivedWorkspaceToRestore => (
                "Restore archived workspace".into(),
                "Up/Down · Enter · Backspace",
            ),
            PaletteMode::PickWorkspaceForDelete => {
                ("Delete workspace".into(), "Up/Down · Enter · Backspace")
            }
            PaletteMode::OpenBrowserSessions => {
                ("Open browser sessions".into(), "Up/Down · Enter · Esc")
            }
            PaletteMode::ConfirmDeleteWorkspace { workspace_id } => {
                let name = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(workspace_id)
                    .map(|w| w.name.clone())
                    .unwrap_or_else(|| "workspace".into());
                (
                    format!("Delete workspace: {name}? Chats move to General."),
                    "Enter · Esc",
                )
            }
            PaletteMode::Workspaces => ("Workspaces".into(), "Up/Down · Enter · Backspace"),
            PaletteMode::TabContext {
                target_session_key: key,
            } => {
                let title = self
                    .find_session_by_key(key)
                    .map(|s| {
                        self.sidebar_state
                            .workspace_store
                            .effective_title(key, &s.title)
                            .to_string()
                    })
                    .unwrap_or_else(|| key.to_string());
                (format!("Session actions: {title}"), "Backspace to return")
            }
            PaletteMode::Global => ("Command palette".into(), "Up/Down · Enter · Esc"),
        };

        let dock = self.palette_dock_placement();
        let modal_width = dock.map_or(PALETTE_WIDTH, |(_, width)| width);
        div()
            .id("palette-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(hsla(0.0, 0.0, 0.0, 0.58))
            .flex()
            .items_start()
            .when_some(dock, |el, (left, _)| el.justify_start().pl(px(left)))
            .when(dock.is_none(), |el| el.justify_center())
            .pt(px(88.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.close_palette();
                this.focus_active_surface_default(window, cx);
                cx.notify();
            }))
            .child(
                v_flex()
                    .id("palette-modal")
                    .test_support()
                    .w(px(modal_width))
                    .max_h(px(520.0))
                    .rounded(RADIUS_MODAL)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .occlude()
                    .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                        this.handle_palette_escape(window, cx);
                    }))
                    .capture_action(cx.listener(|this, _: &input::MoveUp, _, cx| {
                        if this.table_modal_state.is_open() {
                            cx.stop_propagation();
                            return;
                        }
                        this.palette_move_selection(-1, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|this, _: &input::MoveDown, _, cx| {
                        if this.table_modal_state.is_open() {
                            cx.stop_propagation();
                            return;
                        }
                        this.palette_move_selection(1, cx);
                        cx.stop_propagation();
                    }))
                    .when(
                        matches!(self.palette_state.mode, PaletteMode::Reminder { .. }),
                        |el| el.key_context("HibernatePicker"),
                    )
                    .when(
                        matches!(
                            self.palette_state.mode,
                            PaletteMode::DraftProjectPicker { .. }
                        ),
                        |el| el.key_context("DraftProjectPicker"),
                    )
                    .capture_action(cx.listener(
                        |this, _: &crate::app::ToggleHibernateMode, _, cx| {
                            if matches!(this.palette_state.mode, PaletteMode::Reminder { .. }) {
                                this.palette_state.mode.toggle_wake_on_reply();
                                cx.stop_propagation();
                                cx.notify();
                            }
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &crate::app::LauncherNextScope, window, cx| {
                            if let PaletteMode::DraftProjectPicker { scope } =
                                &this.palette_state.mode
                            {
                                let hosts = this.connected_project_hosts();
                                let next = launcher::cycle_launcher_scope(scope, &hosts, false);
                                this.set_draft_launcher_scope(next, window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .capture_action(cx.listener(
                        |this, _: &crate::app::LauncherPrevScope, window, cx| {
                            if let PaletteMode::DraftProjectPicker { scope } =
                                &this.palette_state.mode
                            {
                                let hosts = this.connected_project_hosts();
                                let next = launcher::cycle_launcher_scope(scope, &hosts, true);
                                this.set_draft_launcher_scope(next, window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .capture_action(cx.listener(|this, _: &input::Enter, window, cx| {
                        if this.table_modal_state.is_open() {
                            cx.stop_propagation();
                            return;
                        }
                        this.execute_selected_palette_row(Some(window), cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|this, _: &input::Backspace, window, cx| {
                        if this.table_modal_state.is_open() {
                            cx.stop_propagation();
                            return;
                        }
                        if this.palette_try_exit_submenu(Some(window), cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &input::Escape, window, cx| {
                        this.handle_palette_escape(window, cx);
                        cx.stop_propagation();
                    }))
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        this.handle_palette_capture_keydown(ev, window, cx);
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_up(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .id("palette-context-banner")
                            .test_support()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .pl(px(PALETTE_LEAD_INSET))
                            .pr_4()
                            .pt_3()
                            .pb_2()
                            .border_b_1()
                            .border_color(theme::border_subtle())
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .id("palette-title")
                                            .test_support()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text_primary())
                                            .child(title.clone().test_text(title)),
                                    )
                                    .when(hibernate, |el| {
                                        el.child(
                                            div()
                                                .id("hibernate-wake-mode")
                                                .test_support()
                                                .role(Role::Button)
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .px_2p5()
                                                .py_1()
                                                .rounded(RADIUS_CHIP)
                                                .bg(theme::bg_active_row())
                                                .border_1()
                                                .border_color(theme::accent_blue())
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::text_primary())
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme::bg_hover()))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.palette_state.mode.toggle_wake_on_reply();
                                                    cx.notify();
                                                }))
                                                .child(Label::new(
                                                    if self.palette_state.mode.wake_on_reply() {
                                                        "Wake on reply"
                                                    } else {
                                                        "Stay hidden"
                                                    },
                                                )),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("palette-keyboard-hint")
                                    .test_support()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child(hint),
                            ),
                    )
                    .child(
                        div()
                            .id("palette-search-row")
                            .test_support()
                            .pl(px(PALETTE_LEAD_INSET))
                            .pr_3()
                            .py_2p5()
                            .border_b_1()
                            .border_color(theme::border_subtle())
                            .child(
                                Input::new(&self.inputs.palette_input)
                                    .id("palette-search")
                                    // The row owns the gutter, so the caret and
                                    // placeholder sit on the shared lead line.
                                    .pl(px(0.0))
                                    .appearance(false),
                            ),
                    )
                    .when_some(draft_scope, |el, scope| {
                        el.child(self.render_draft_launcher_scope_bar(&scope, &query, cx))
                    })
                    .child(list)
                    .when(show_launcher_footer, |el| {
                        el.child(self.render_draft_launcher_footer(cx))
                    }),
            )
    }
}

#[cfg(test)]
#[path = "palette_tests.rs"]
mod tests;
