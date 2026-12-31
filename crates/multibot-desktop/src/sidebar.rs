#[path = "sidebar_favicons.rs"]
mod favicons;
#[path = "sidebar_rows.rs"]
mod rows;
#[path = "sidebar_workspaces.rs"]
mod workspaces;

use crate::app::{CloseOverlay, MultibotView};
use crate::icons::{self, lucide_icon};
use crate::state::{ActiveModal, MainSurface, SharedAppStore};
use crate::theme::{self, RADIUS_CHIP, RADIUS_ROW};
use gpui_kit::base::TestTextExt;
use gpui_kit::{
    AppContext, ClickEvent, Context, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, KeyDownEvent, Modifiers, ModifiersChangedEvent, MouseButton, ParentElement, Point,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Window,
    component::{
        Sizable,
        button::Button,
        h_flex,
        input::{Input, InputEvent, InputState},
        label::Label,
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px, rgb,
};
use multibot_core::SidebarMode;
use multibot_core::chat_scroll::UnreadVisit;
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, MAX_SESSION_TITLE_CHARS, ReorderDirection, STARRED_WORKSPACE_ID,
    SessionInput, SidebarRow, SmartSection, WorkspaceStore, WorkspaceView, canonical_session_key,
    is_room_session_key, is_smart_section_id, now_unix_ms,
};
use multibot_proto::{AgentKind, ClientRequest, SessionSummary};

pub(crate) const SLEEPING_ROW_OPACITY: f32 = 0.65;

/// Whether a row's title steps back so that open chats and chats that need the user stand out.
pub(crate) fn should_recede_sidebar_row(
    is_selected: bool,
    is_unread: bool,
    is_working: bool,
    needs_permission_or_blocked: bool,
) -> bool {
    if is_selected || needs_permission_or_blocked || is_unread {
        return false;
    }
    is_working || !is_unread
}

/// Title color and content opacity of a sidebar row. A sleeping row looks like an unloaded
/// browser tab, dimmer than a row that was only read.
pub(crate) fn sidebar_row_tone(
    is_selected: bool,
    idle_sleeping: bool,
    muted: bool,
    recede: bool,
) -> (Hsla, f32) {
    if idle_sleeping && !is_selected {
        (theme::text_muted(), SLEEPING_ROW_OPACITY)
    } else if muted {
        (theme::text_muted(), 1.0)
    } else if recede {
        (theme::text_secondary(), 1.0)
    } else {
        (theme::text_primary(), 1.0)
    }
}

pub(crate) fn compute_sidebar_focus_scroll_y(
    item_top: f32,
    item_bottom: f32,
    viewport_top: f32,
    viewport_bottom: f32,
    current_scroll_y: f32,
    max_scroll_y: f32,
) -> Option<f32> {
    if max_scroll_y <= 0.0 || viewport_bottom <= viewport_top {
        return None;
    }
    if item_top >= viewport_top && item_bottom <= viewport_bottom {
        return None;
    }
    let viewport_height = (viewport_bottom - viewport_top).max(1.0);
    let item_content_top = current_scroll_y + (item_top - viewport_top);
    let target = (item_content_top - viewport_height * 0.45).clamp(0.0, max_scroll_y);
    ((target - current_scroll_y).abs() > 0.5).then_some(target)
}

pub(crate) fn session_subtitle(
    agent: AgentKind,
    cwd: Option<&str>,
    shell_preview: Option<&str>,
) -> String {
    let cli = match agent {
        AgentKind::Claude => "cld",
        AgentKind::Codex => "cdx",
        AgentKind::Antigravity => "agy",
        AgentKind::Pi => "pi",
        AgentKind::Cursor => "cur",
        AgentKind::Shell => shell_preview
            .and_then(|preview| preview.split(" · ").next())
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .unwrap_or("shl"),
    };
    let directory = cwd
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(multibot_core::inbox::path_leaf);
    match directory {
        Some(directory) => format!("{cli} · {directory}"),
        None => cli.to_string(),
    }
}

#[derive(Clone)]
struct SidebarSessionDrag {
    session_key: String,
    title: String,
}

impl Render for SidebarSessionDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .max_w(px(240.0))
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .text_sm()
            .text_color(theme::text_primary())
            .truncate()
            .child(self.title.clone())
    }
}

#[derive(Clone)]
struct SidebarGroupDrag {
    group_id: String,
    name: String,
    index: usize,
}

impl Render for SidebarGroupDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .max_w(px(240.0))
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_muted())
            .truncate()
            .child(self.name.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineRenameState {
    pub session_key: String,
    pub session_id: String,
    pub original: String,
    pub draft: String,
    pub all_selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenameKeyOutcome {
    Consumed,
    Commit,
    Cancel,
    Ignored,
}

impl InlineRenameState {
    pub(crate) fn new(session_key: String, session_id: String, original: String) -> Self {
        Self {
            session_key,
            session_id,
            draft: original.clone(),
            original,
            all_selected: true,
        }
    }

    pub(crate) fn render_text(&self) -> gpui_kit::StyledText {
        let text = if self.all_selected {
            self.draft.clone()
        } else {
            format!("{}|", self.draft)
        };
        gpui_kit::StyledText::new(text).with_highlights(self.all_selected.then_some((
            0..self.draft.len(),
            gpui_kit::HighlightStyle {
                background_color: Some(theme::accent_blue()),
                ..Default::default()
            },
        )))
    }

    pub(crate) fn handle_key(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        modifiers: Modifiers,
    ) -> RenameKeyOutcome {
        if key.eq_ignore_ascii_case("enter") {
            return RenameKeyOutcome::Commit;
        }
        if key.eq_ignore_ascii_case("escape") {
            return RenameKeyOutcome::Cancel;
        }
        if key.eq_ignore_ascii_case("backspace") || key.eq_ignore_ascii_case("delete") {
            if self.all_selected {
                self.draft.clear();
                self.all_selected = false;
            } else if key.eq_ignore_ascii_case("backspace") {
                self.draft.pop();
            }
            return RenameKeyOutcome::Consumed;
        }
        if modifiers.control || modifiers.alt || modifiers.platform {
            return RenameKeyOutcome::Ignored;
        }
        if let Some(ch_str) = key_char {
            let mut saw_printable = false;
            for ch in ch_str.chars() {
                if !ch.is_control() {
                    saw_printable = true;
                    if self.all_selected {
                        self.draft.clear();
                        self.all_selected = false;
                    }
                    if self.draft.chars().count() < MAX_SESSION_TITLE_CHARS {
                        self.draft.push(ch);
                    }
                }
            }
            if saw_printable {
                return RenameKeyOutcome::Consumed;
            }
        } else if key.chars().count() == 1 {
            let ch = key.chars().next().unwrap();
            if !ch.is_control() {
                if self.all_selected {
                    self.draft.clear();
                    self.all_selected = false;
                }
                if self.draft.chars().count() < MAX_SESSION_TITLE_CHARS {
                    let to_push = if modifiers.shift {
                        ch.to_ascii_uppercase()
                    } else {
                        ch
                    };
                    self.draft.push(to_push);
                }
                return RenameKeyOutcome::Consumed;
            }
        }
        RenameKeyOutcome::Ignored
    }
}

/// AltGr-safe check: show `1..9` jump badges ONLY when `Ctrl` is held without `Alt`, `Shift`,
/// or `Platform` (never fires on European AltGr chords).
pub(crate) fn should_show_jump_badges(modifiers: Modifiers) -> bool {
    modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.platform
}

#[derive(Debug, Clone)]
pub(crate) struct GroupRenameState {
    pub group_id: String,
    pub input: Entity<InputState>,
}

// Not `Clone`: `frequent_dwell_timer` owns a cancellable task, and a copy would
// leave two timers racing to record the same visit.
#[derive(Debug)]
pub(crate) struct SidebarState {
    pub hovered_session_key: Option<String>,
    pub favicon_paths: std::collections::HashMap<String, std::path::PathBuf>,
    /// Favicon file name -> light ink that needs a dark tile on the Day theme.
    pub favicon_needs_backing: std::collections::HashMap<String, bool>,
    pub favicon_dir_override: Option<std::path::PathBuf>,
    pub mode: SidebarMode,
    pub scroll_handle: gpui_kit::ScrollHandle,
    pub rail_scroll_handle: gpui_kit::ScrollHandle,
    pub last_scrolled_key: Option<String>,
    pub last_scrolled_mode: SidebarMode,
    pub workspace_store: WorkspaceStore,
    pub active_workspace_id: String,
    pub active_workspace_view: WorkspaceView,
    pub unread_only: bool,
    pub recents_collapsed: bool,
    pub dev_stats_expanded: bool,
    pub show_jump_badges: bool,
    pub previous_session_key: Option<String>,
    pub pending_shell_dissolve: Option<(String, std::time::Instant)>,
    pub rename: Option<InlineRenameState>,
    pub group_rename: Option<GroupRenameState>,
    pub last_group_click_toggle: Option<(String, std::time::Instant)>,
    pub new_workspace_draft: Option<String>,
    pub persist_to_disk: bool,
    #[cfg(test)]
    pub workspace_path_override: Option<std::path::PathBuf>,
    pub focus_handle: Option<FocusHandle>,
    /// Last session opened inside each workspace, so a workspace switch restores it.
    pub last_selected_session_by_workspace: std::collections::HashMap<String, String>,
    /// Ranked `Frequent` order captured on entry, so a click cannot re-sort rows.
    pub frozen_frequent_order: Option<Vec<String>>,
    /// Smart section the open chat was opened from. The row stays there until the user
    /// switches away, so reading or waking a chat cannot move it out from under the cursor.
    pub pinned_smart_section: Option<(String, SmartSection)>,
    /// One-shot dwell timer that records a `Frequent` visit after the user stays
    /// `FREQUENT_DWELL_MS` on a session. Dropping it cancels the pending visit.
    pub frequent_dwell_timer: Option<gpui_kit::Task<()>>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            hovered_session_key: None,
            favicon_paths: Default::default(),
            favicon_needs_backing: Default::default(),
            favicon_dir_override: None,
            mode: SidebarMode::Open,
            scroll_handle: gpui_kit::ScrollHandle::new(),
            rail_scroll_handle: gpui_kit::ScrollHandle::new(),
            last_scrolled_key: None,
            last_scrolled_mode: SidebarMode::Open,
            workspace_store: WorkspaceStore::new(),
            active_workspace_id: ALL_WORKSPACES_ID.to_string(),
            active_workspace_view: WorkspaceView::All,
            unread_only: false,
            recents_collapsed: false,
            dev_stats_expanded: false,
            show_jump_badges: false,
            previous_session_key: None,
            pending_shell_dissolve: None,
            rename: None,
            group_rename: None,
            last_group_click_toggle: None,
            new_workspace_draft: None,
            persist_to_disk: false,
            #[cfg(test)]
            workspace_path_override: None,
            focus_handle: None,
            last_selected_session_by_workspace: Default::default(),
            frozen_frequent_order: None,
            pinned_smart_section: None,
            frequent_dwell_timer: None,
        }
    }
}

impl SidebarState {
    pub(crate) fn confirm_shell_dissolve(&mut self, key: &str, now: std::time::Instant) -> bool {
        if self
            .pending_shell_dissolve
            .take()
            .is_some_and(|(pending, started)| {
                pending == key && now.duration_since(started) < std::time::Duration::from_secs(8)
            })
        {
            return true;
        }
        self.pending_shell_dissolve = Some((key.to_string(), now));
        false
    }

    pub(crate) fn is_shown(&self) -> bool {
        !matches!(self.mode, SidebarMode::Hidden)
    }

    pub(crate) fn cycle(&mut self) {
        self.mode = self.mode.cycle();
    }

    pub(crate) fn set_mode(&mut self, mode: SidebarMode) {
        self.mode = mode;
    }
}

fn parse_hex_color(hex: &str) -> Option<Hsla> {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return None;
    }
    let val = u32::from_str_radix(trimmed, 16).ok()?;
    Some(rgb(val).into())
}

impl MultibotView {
    pub(crate) fn current_host_label(&self) -> &str {
        self.connection.connected_host.as_deref().unwrap_or("local")
    }

    pub(crate) fn tx_for_host(
        &self,
        host: &str,
    ) -> Option<&tokio::sync::mpsc::UnboundedSender<ClientRequest>> {
        self.connection.host_txs.get(host).or({
            // Never send a disconnected host's requests to another server.
            if self.connection.host_statuses.is_empty() {
                self.connection.daemon_tx.as_ref()
            } else {
                None
            }
        })
    }

    pub(crate) fn active_session_host(&self) -> &str {
        self.chat_state
            .draft_session
            .as_ref()
            .map(|draft| draft.host.as_str())
            .or(self.selection.selected_session_host.as_deref())
            .unwrap_or_else(|| self.current_host_label())
    }

    pub(crate) fn active_session_tx(
        &self,
    ) -> Option<&tokio::sync::mpsc::UnboundedSender<ClientRequest>> {
        self.tx_for_host(self.active_session_host())
    }

    pub(crate) fn host_for_summary(&self, session: &SessionSummary) -> String {
        self.connection
            .host_sessions
            .iter()
            .find(|(_, s)| s == session)
            .map(|(host, _)| host.clone())
            .unwrap_or_else(|| self.active_session_host().to_string())
    }

    pub(crate) fn session_key_for(&self, session: &SessionSummary) -> String {
        let host = if self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| s == session)
        {
            self.active_session_host().to_string()
        } else {
            self.host_for_summary(session)
        };
        canonical_session_key(&host, session.agent, &session.id)
    }

    pub(crate) fn session_inputs(&self) -> Vec<SessionInput<'_>> {
        if !self.connection.host_sessions.is_empty() {
            return self
                .connection
                .host_sessions
                .iter()
                .map(|(host, summary)| SessionInput {
                    key: canonical_session_key(host, summary.agent, &summary.id),
                    host,
                    summary,
                })
                .collect();
        }
        let host = self.current_host_label();
        self.connection
            .sessions
            .iter()
            .map(|summary| SessionInput {
                key: canonical_session_key(host, summary.agent, &summary.id),
                host,
                summary,
            })
            .collect()
    }

    /// Bot sessions plus rooms: every row the sidebar, `Ctrl+Tab`, `Ctrl+1..9` and `Ctrl+K`
    /// navigate. Daemon operations use [`Self::session_inputs`], which never holds a room.
    pub(crate) fn navigable_session_inputs(&self) -> Vec<SessionInput<'_>> {
        let mut inputs = self.session_inputs();
        inputs.extend(self.rooms.sidebar_items.iter().map(|item| SessionInput {
            key: item.key.clone(),
            host: &item.host,
            summary: &item.summary,
        }));
        inputs
    }

    /// Sidebar key of what the main column shows: the open room, else the selected chat.
    pub(crate) fn active_sidebar_item_key(&self) -> Option<String> {
        self.open_room_key().or_else(|| {
            self.selection
                .selected_session
                .as_ref()
                .map(|s| self.session_key_for(s))
        })
    }

    /// Title and summary of any sidebar row, room or chat.
    pub(crate) fn find_sidebar_item(&self, key: &str) -> Option<SessionSummary> {
        self.room_sidebar_item(key)
            .map(|item| item.summary.clone())
            .or_else(|| self.find_session_by_key(key))
    }

    pub(crate) fn host_for_session_key(&self, key: &str) -> Option<(String, SessionSummary)> {
        self.session_inputs()
            .into_iter()
            .find(|s| s.key == key || s.summary.id == key)
            .map(|s| (s.host.to_string(), s.summary.clone()))
    }

    pub(crate) fn find_session_by_key(&self, key: &str) -> Option<SessionSummary> {
        self.host_for_session_key(key).map(|(_, s)| s)
    }

    pub(crate) fn open_session_key_with_tracking(
        &mut self,
        key: &str,
        from_inbox: bool,
        cx: &mut Context<Self>,
    ) {
        if self.open_room_key_with_tracking(key, cx) {
            return;
        }
        if let Some((host, session)) = self.host_for_session_key(key) {
            self.open_session_on_host(host, session, from_inbox, cx);
        }
    }

    pub(crate) fn commit_session_rename(
        &mut self,
        session_key: &str,
        draft: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        // A room's name lives on `multibotd`, so rename the room there and keep no local override.
        if let Some(item) = self.room_sidebar_item(session_key).cloned() {
            return self.commit_room_rename(&item, session_key, draft, cx);
        }
        let Some(clean) = self
            .sidebar_state
            .workspace_store
            .apply_session_rename(session_key, draft)
        else {
            self.sidebar_state.rename = None;
            self.inbox_state.rename = None;
            cx.notify();
            return false;
        };

        if let Some((host, mut session)) = self.host_for_session_key(session_key) {
            session.title = clean.clone();
            if let Some(tx) = self.tx_for_host(&host) {
                let _ = tx.send(ClientRequest::RenameSession {
                    session_id: session.id.clone(),
                    agent: session.agent,
                    source_path: session.source_path.clone(),
                    title: clean,
                });
            }
            for (h, s) in &mut self.connection.host_sessions {
                if h == &host && s.id == session.id && s.agent == session.agent {
                    *s = session.clone();
                }
            }
            if self.connection.host_statuses.is_empty() {
                for s in &mut self.connection.sessions {
                    if s.id == session.id && s.agent == session.agent {
                        *s = session.clone();
                    }
                }
            }
            if self.active_session_host() == host
                && self
                    .selection
                    .selected_session
                    .as_ref()
                    .is_some_and(|s| s.id == session.id && s.agent == session.agent)
            {
                self.selection.selected_session = Some(session);
            }
        }

        self.sidebar_state.rename = None;
        self.inbox_state.rename = None;
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        self.sync_sessions_to_shared(cx);
        cx.notify();
        true
    }

    /// Renames a room on its host, updates the shared store right away, and drops any local
    /// sidebar title override so the server name is the only one (MBRU-426).
    pub(crate) fn commit_room_rename(
        &mut self,
        item: &crate::rooms::RoomSidebarItem,
        session_key: &str,
        draft: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sidebar_state.rename = None;
        self.inbox_state.rename = None;
        let Some(clean) = crate::rooms::clean_room_name(draft) else {
            cx.notify();
            return false;
        };
        let Some(room) = self.find_room(&item.host, &item.summary.id, cx) else {
            cx.notify();
            return false;
        };
        let member_session_ids: Vec<String> =
            room.members.iter().map(|m| m.session_id.clone()).collect();
        let sent = self.tx_for_host(&item.host).is_some_and(|tx| {
            tx.send(ClientRequest::UpdateRoomMembers {
                room_id: room.id.clone(),
                name: Some(clean.clone()),
                member_session_ids,
            })
            .is_ok()
        });
        if !sent {
            self.notice = Some(format!("Not connected to {}.", item.host));
            cx.notify();
            return false;
        }
        if cx.has_global::<SharedAppStore>() {
            let store = cx.global_mut::<SharedAppStore>();
            if let Some(rooms) = store.host_rooms.get_mut(&item.host)
                && let Some(stored) = rooms.iter_mut().find(|r| r.id == room.id)
            {
                stored.name = clean;
            }
            store.bump_revision();
        }
        self.sync_room_sidebar_items(cx);
        if self
            .sidebar_state
            .workspace_store
            .session_titles
            .remove(session_key)
            .is_some()
        {
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn ensure_sidebar_focus_handle(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        if let Some(ref fh) = self.sidebar_state.focus_handle {
            return fh.clone();
        }
        let fh = cx.focus_handle();
        self.sidebar_state.focus_handle = Some(fh.clone());
        fh
    }

    pub(crate) fn focus_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.ensure_sidebar_focus_handle(cx);
        window.focus(&fh, cx);
    }

    pub(crate) fn start_sidebar_rename(&mut self, session_key: String, cx: &mut Context<Self>) {
        if !self.can_mount_sidebar_rename(&session_key) {
            return;
        }
        if let Some(sess) = self.find_sidebar_item(&session_key) {
            let current = self
                .sidebar_state
                .workspace_store
                .effective_title(&session_key, &sess.title)
                .to_string();
            let _ = self.ensure_sidebar_focus_handle(cx);
            self.inbox_state.rename = None;
            self.sidebar_state.rename = Some(InlineRenameState::new(session_key, sess.id, current));
            cx.notify();
        }
    }

    pub(crate) fn dismiss_conflicting_chat_overlays_for_rename(&mut self) {
        self.slash_picker_state.close();
        self.chat_state.close_find();
        self.chat_state.reply_quote = None;
        self.chat_state.clear_nav_focus();
        self.chat_state.message_action_menu_open = false;
    }

    pub(crate) fn start_sidebar_rename_with_window(
        &mut self,
        session_key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_sidebar_rename(session_key, cx);
        if self.sidebar_state.rename.is_some() {
            if self.sidebar_state.mode == SidebarMode::Open {
                self.focus_sidebar(window, cx);
            } else {
                window.focus(&self.focus.root_focus_handle, cx);
            }
        }
    }

    /// Updates AltGr-safe `1..9` jump badge visibility on modifier changes (also exposed for M6 root forwarding).
    pub(crate) fn handle_modifiers_changed(
        &mut self,
        ev: &ModifiersChangedEvent,
        cx: &mut Context<Self>,
    ) {
        let next = should_show_jump_badges(ev.modifiers);
        if self.sidebar_state.show_jump_badges != next {
            self.sidebar_state.show_jump_badges = next;
            cx.notify();
        }
    }

    fn handle_sidebar_keydown(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::None
            || self.table_modal_state.is_open()
            || self.has_mounted_chat_overlay()
        {
            return;
        }
        let key = ev.keystroke.key.as_str();
        let key_char = ev.keystroke.key_char.as_deref();
        let mods = ev.keystroke.modifiers;

        if self.sidebar_state.rename.is_some() {
            if !self.is_sidebar_rename_mounted() {
                self.sidebar_state.rename = None;
            } else if let Some(ref mut rename) = self.sidebar_state.rename {
                let outcome = rename.handle_key(key, key_char, mods);
                match outcome {
                    RenameKeyOutcome::Consumed => {
                        cx.stop_propagation();
                        cx.notify();
                    }
                    RenameKeyOutcome::Commit => {
                        let key_str = rename.session_key.clone();
                        let draft = rename.draft.clone();
                        self.commit_session_rename(&key_str, &draft, cx);
                        cx.stop_propagation();
                    }
                    RenameKeyOutcome::Cancel => {
                        self.sidebar_state.rename = None;
                        cx.stop_propagation();
                        cx.notify();
                    }
                    RenameKeyOutcome::Ignored => {}
                }
                return;
            }
        }

        if let Some(ref mut draft) = self.sidebar_state.new_workspace_draft {
            if key.eq_ignore_ascii_case("enter") {
                let name = draft.clone();
                self.sidebar_state.new_workspace_draft = None;
                if let Ok(ws) = self
                    .sidebar_state
                    .workspace_store
                    .create_workspace(&name, None)
                {
                    self.switch_to_workspace_and_select(ws.id, WorkspaceView::All, cx);
                    self.persist_workspace_store_if_enabled();
                    self.sync_workspace_to_shared(cx);
                }
                cx.stop_propagation();
                cx.notify();
            } else if key.eq_ignore_ascii_case("escape") {
                self.sidebar_state.new_workspace_draft = None;
                cx.stop_propagation();
                cx.notify();
            } else if key.eq_ignore_ascii_case("backspace") {
                draft.pop();
                cx.stop_propagation();
                cx.notify();
            } else if !mods.control && !mods.alt && !mods.platform
                && let Some(cs) = key_char
            {
                for ch in cs.chars() {
                    if !ch.is_control() && draft.chars().count() < MAX_SESSION_TITLE_CHARS {
                        draft.push(ch);
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_unix_ms();
        let inputs = self.navigable_session_inputs();
        let active_key = self.active_sidebar_item_key();
        let layout = self.sidebar_layout(now);
        let unread_count = self
            .sidebar_state
            .workspace_store
            .inbox_unread_count_at(&inputs, now);
        let jump_badges = self.sidebar_state.show_jump_badges;
        let jump_index_for = |session_key: &str| -> Option<usize> {
            layout
                .ctrl_digit_order
                .iter()
                .position(|k| k == session_key)
                .filter(|&i| i < 9)
                .map(|i| i + 1)
        };

        if matches!(self.sidebar_state.mode, SidebarMode::Collapsed) {
            return self
                .render_collapsed_sidebar(layout, unread_count, jump_badges, now, cx)
                .into_any_element();
        }

        let in_starred = self.sidebar_state.active_workspace_id == STARRED_WORKSPACE_ID;

        let store = &self.sidebar_state.workspace_store;
        let active_label = if self.sidebar_state.active_workspace_id == ALL_WORKSPACES_ID {
            match self.sidebar_state.active_workspace_view {
                WorkspaceView::All => "All",
                WorkspaceView::Frequent => "Frequent",
                WorkspaceView::Favorites => "Favorites",
                WorkspaceView::Proactive => "Proactive",
            }
        } else if in_starred {
            "Favorites"
        } else {
            store
                .workspace_by_id(&self.sidebar_state.active_workspace_id)
                .map(|ws| ws.name.as_str())
                .unwrap_or("All")
        };
        let ws_strip = Button::new("workspace-switcher")
            .w_full()
            .pr(px(7.0))
            .bg(theme::bg_surface())
            .rounded(RADIUS_CHIP)
            .label(active_label.to_string())
            .tooltip(crate::icons::shortcut_tooltip(
                "Switch workspace",
                "workspace.switcher",
            ))
            .child(div().flex_1())
            .child(lucide_icon(icons::CHEVRON_DOWN, 12.0))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_workspace_switcher(window, cx);
            }));

        // Sessions scroll contents: Pinned Grid -> Groups -> Recents
        let update_card = self.render_update_card(false, cx);
        let top_inset =
            56.0 + if self.sidebar_state.new_workspace_draft.is_some() {
                48.0
            } else {
                0.0
            } + if self.sidebar_state.unread_only {
                36.0
            } else {
                0.0
            };
        let bottom_inset = if update_card.is_some() { 220.0 } else { 52.0 };
        let mut active_child_idx = None;
        let active_pin_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
        let mut child_idx = 0;
        let mut sessions_content = v_flex()
            .flex_1()
            .h_full()
            .min_h_0()
            .gap_1()
            .px_3()
            .pt(px(top_inset))
            .pb(px(bottom_inset));

        if let Some(draft) = self.chat_state.draft_session.as_ref() {
            let subtitle = session_subtitle(draft.agent, draft.cwd.as_deref(), None);
            let subtitle = if draft.cwd.is_none() {
                format!("{subtitle} · No project")
            } else {
                subtitle
            };
            sessions_content = sessions_content.child(
                div()
                    .id("sidebar-draft-row")
                    .test_support()
                    .role(Role::Button)
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_ROW)
                    .bg(theme::bg_active_row())
                    .hover(|s| s.bg(theme::bg_hover()))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.inputs
                            .prompt_input
                            .update(cx, |input, cx| input.focus(window, cx));
                    }))
                    .child(
                        h_flex().items_center().gap_2p5().child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(theme::text_primary())
                                        .truncate()
                                        .child("New chat")
                                        .test_text("New chat"),
                                )
                                .child(
                                    div()
                                        .id("sidebar-draft-subtitle")
                                        .test_support()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .truncate()
                                        .child(Label::new(subtitle)),
                                ),
                        ),
                    ),
            );
            child_idx += 1;
        }

        // 1. Pinned sessions
        if !layout.pinned_tiles.is_empty() {
            sessions_content = sessions_content.child(
                div()
                    .id("sidebar-pinned-header")
                    .test_support()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .cursor_pointer()
                    .rounded(RADIUS_ROW)
                    .hover(|s| s.bg(theme::bg_hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_state.workspace_store.pinned_section_collapsed =
                            !this.sidebar_state.workspace_store.pinned_section_collapsed;
                        this.persist_workspace_store_if_enabled();
                        this.sync_workspace_to_shared(cx);
                        cx.notify();
                    }))
                    .child(Label::new("Pinned")),
            );
            if !self.sidebar_state.workspace_store.pinned_section_collapsed {
                let mut pin_grid = v_flex().gap_0p5();
                let active_pin_idx = layout
                    .pinned_tiles
                    .iter()
                    .position(|row| active_key.as_deref() == Some(row.session_key.as_str()));
                let pin_bounds = active_pin_bounds.clone();
                pin_grid = pin_grid.on_children_prepainted(move |bounds, _, _| {
                    pin_bounds.set(active_pin_idx.and_then(|idx| bounds.get(idx).copied()));
                });
                for (idx, row) in layout.pinned_tiles.iter().enumerate() {
                    let is_selected = active_key.as_deref() == Some(row.session_key.as_str());
                    if is_selected {
                        active_child_idx = Some(child_idx + 1);
                    }
                    let badge = if jump_badges {
                        jump_index_for(&row.session_key)
                    } else {
                        None
                    };
                    pin_grid = pin_grid.child(self.render_sidebar_session_row(
                        SharedString::from(format!("sidebar-pin-{idx}")),
                        row,
                        is_selected,
                        badge,
                        cx,
                    ));
                }
                sessions_content = sessions_content
                    .child(pin_grid.mt_1().id("sidebar-pinned-grid").test_support());
                child_idx += 2;
            } else {
                child_idx += 1;
            }
        }

        // 2. Collapsible Named Groups (Ctrl+G)
        for (g_idx, gv) in layout.groups.iter().enumerate() {
            let collapsed = gv.group.collapsed;
            let is_smart = is_smart_section_id(&gv.group.id);
            let dot_color = gv.group.color.as_deref().and_then(parse_hex_color);
            let drop_group = gv.group.id.clone();
            let group_id = gv.group.id.clone();
            let rename_input = self
                .sidebar_state
                .group_rename
                .as_ref()
                .filter(|rename| rename.group_id == group_id)
                .map(|rename| rename.input.clone());
            let group_drag = SidebarGroupDrag {
                group_id: group_id.clone(),
                name: gv.group.name.clone(),
                index: g_idx,
            };
            let renaming = rename_input.is_some();
            sessions_content = sessions_content.child(
                div()
                    .id(SharedString::from(format!("sidebar-group-{g_idx}")))
                    .when(child_idx > 0, |el| el.mt_1())
                    .test_support()
                    .cursor_pointer()
                    // Clicks fire on mouse-up, so a drag (GPUI's >2px threshold) never toggles collapse.
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if is_smart {
                            this.toggle_smart_section(&group_id, cx);
                            return;
                        }
                        if this.sidebar_state.group_rename.is_some() {
                            return;
                        }
                        if ev.click_count() == 1 {
                            this.sidebar_state
                                .workspace_store
                                .toggle_group_collapsed(&group_id);
                            this.sidebar_state.last_group_click_toggle =
                                Some((group_id.clone(), std::time::Instant::now()));
                            this.persist_workspace_store_if_enabled();
                            this.sync_workspace_to_shared(cx);
                            cx.notify();
                        } else if ev.click_count() == 2 {
                            // Undo the first click so renaming preserves the group's visibility.
                            if this.sidebar_state.last_group_click_toggle.take().is_some_and(
                                |(id, at)| id == group_id
                                    && at.elapsed() < std::time::Duration::from_millis(600),
                            ) {
                                this.sidebar_state
                                    .workspace_store
                                    .toggle_group_collapsed(&group_id);
                                this.persist_workspace_store_if_enabled();
                                this.sync_workspace_to_shared(cx);
                            }
                            this.start_group_rename(group_id.clone(), window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .px_2()
                    .py_1()
                    .rounded(RADIUS_ROW)
                    .when(!renaming && !is_smart, |el| {
                        el.on_drag(group_drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    })
                    .when(!is_smart, |el| {
                        el.drag_over::<SidebarGroupDrag>(move |style, drag, _, _| {
                            crate::settings::workspaces::drop_line(style, drag.index, g_idx)
                        })
                        .drag_over::<SidebarSessionDrag>(|style, _, _, _| {
                            style.bg(theme::bg_hover())
                        })
                        .on_drop(cx.listener({
                            let drop_group = drop_group.clone();
                            move |this, drag: &SidebarGroupDrag, _, cx| {
                                this.drop_sidebar_group(&drag.group_id, &drop_group, cx);
                            }
                        }))
                        .on_drop(cx.listener(
                            move |this, drag: &SidebarSessionDrag, _, cx| {
                                this.drop_sidebar_session(&drag.session_key, Some(&drop_group), cx);
                            },
                        ))
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1p5()
                                    .when_some(dot_color, |el, col| {
                                        el.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(RADIUS_CHIP)
                                                .bg(col),
                                        )
                                    })
                                    .child(if let Some(input) = rename_input {
                                        div()
                                            .id("sidebar-group-rename-input")
                                            .test_support()
                                            .capture_key_down(cx.listener(
                                                |this, ev: &KeyDownEvent, window, cx| {
                                                    // Consume submit before Input's Enter action propagates.
                                                    let key = ev.keystroke.key.as_str();
                                                    if !key.eq_ignore_ascii_case("enter")
                                                        && !key.eq_ignore_ascii_case("escape")
                                                    {
                                                        return;
                                                    }
                                                    let rename =
                                                        this.sidebar_state.group_rename.take();
                                                    if let Some(rename) = rename
                                                        && key.eq_ignore_ascii_case("enter")
                                                    {
                                                        let draft = rename
                                                            .input
                                                            .read(cx)
                                                            .value()
                                                            .to_string();
                                                        this.commit_group_rename(
                                                            &rename.group_id,
                                                            &draft,
                                                            cx,
                                                        );
                                                    }
                                                    this.focus_active_surface_default(window, cx);
                                                    cx.stop_propagation();
                                                    window.prevent_default();
                                                    cx.notify();
                                                },
                                            ))
                                            .flex_1()
                                            .min_w_0()
                                            .child(Input::new(&input).small())
                                            .into_any_element()
                                    } else {
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text_muted())
                                            .truncate()
                                            .child(Label::new(gv.group.name.clone()))
                                            .into_any_element()
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child(gv.items.len().to_string()),
                            ),
                    ),
            );

            child_idx += 1;
            if !collapsed {
                for (m_idx, row) in gv.items.iter().enumerate() {
                    let badge = if jump_badges {
                        jump_index_for(&row.session_key)
                    } else {
                        None
                    };
                    if active_key.as_deref() == Some(row.session_key.as_str()) {
                        active_child_idx = Some(child_idx);
                    }
                    child_idx += 1;
                    sessions_content = sessions_content.child(self.render_sidebar_session_row(
                        SharedString::from(format!("sidebar-group-{g_idx}-item-{m_idx}")),
                        row,
                        active_key.as_deref() == Some(row.session_key.as_str()),
                        badge,
                        cx,
                    ));
                }
            }
        }

        // 3. Recents Section
        let recents_start = child_idx;
        let has_recents_header = layout.has_recents_header;
        if has_recents_header {
            sessions_content = sessions_content.child(
                div()
                    .id("sidebar-recents-header")
                    .test_support()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_state.workspace_store.recents_section_collapsed =
                            !this.sidebar_state.workspace_store.recents_section_collapsed;
                        this.sidebar_state.recents_collapsed =
                            this.sidebar_state.workspace_store.recents_section_collapsed;
                        this.persist_workspace_store_if_enabled();
                        this.sync_workspace_to_shared(cx);
                        cx.notify();
                    }))
                    .when(child_idx > 0, |el| el.mt_1())
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .rounded(RADIUS_ROW)
                    .drag_over::<SidebarSessionDrag>(|style, _, _, _| style.bg(theme::bg_hover()))
                    .on_drop(cx.listener(|this, drag: &SidebarSessionDrag, _, cx| {
                        this.drop_sidebar_session(&drag.session_key, None, cx);
                    }))
                    .child(Label::new("Recents")),
            );
            child_idx += 1;
        }

        if self.connection.sessions.is_empty() && self.rooms.sidebar_items.is_empty() {
            sessions_content = sessions_content.child(
                    div()
                        .when(!has_recents_header && recents_start > 0, |el| el.mt_1())
                        .px_3()
                        .py_3()
                        .rounded(RADIUS_ROW)
                        .bg(theme::bg_surface())
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child("Connect to a VPS or local daemon to stream Claude, Antigravity, Codex, Pi & Cursor chats."),
                );
        } else if layout.recents.is_empty()
            && layout.pinned_tiles.is_empty()
            && layout.groups.is_empty()
        {
            sessions_content = sessions_content.child(
                div()
                    .when(!has_recents_header && recents_start > 0, |el| el.mt_1())
                    .px_3()
                    .py_3()
                    .rounded(RADIUS_ROW)
                    .bg(theme::bg_surface())
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(if self.sidebar_state.unread_only {
                        "No unread sessions in this workspace."
                    } else if self.sidebar_state.active_workspace_view == WorkspaceView::Frequent {
                        "Open or message a session to see it here."
                    } else if self.sidebar_state.active_workspace_view == WorkspaceView::Proactive {
                        "Turn on proactive mode in a session to see it here."
                    } else if in_starred {
                        "Star a session with Alt+S to pin it into Starred."
                    } else {
                        "No sessions in this workspace yet."
                    }),
            );
        } else if !(has_recents_header
            && self.sidebar_state.workspace_store.recents_section_collapsed)
        {
            for (idx, row) in layout.recents.iter().enumerate() {
                let badge = if jump_badges {
                    jump_index_for(&row.session_key)
                } else {
                    None
                };
                if active_key.as_deref() == Some(row.session_key.as_str()) {
                    active_child_idx = Some(child_idx);
                }
                child_idx += 1;
                sessions_content = sessions_content.child(
                    self.render_sidebar_session_row(
                        SharedString::from(format!("session-{idx}")),
                        row,
                        active_key.as_deref() == Some(row.session_key.as_str()),
                        badge,
                        cx,
                    )
                    .when(idx == 0 && !has_recents_header && recents_start > 0, |el| {
                        el.mt_1()
                    }),
                );
            }
        }
        let view = cx.entity().downgrade();
        let sessions_content = sessions_content
            .on_children_prepainted(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    if active_key.is_none()
                        || (this.sidebar_state.last_scrolled_key == active_key
                            && this.sidebar_state.last_scrolled_mode == this.sidebar_state.mode)
                    {
                        return;
                    }
                    let handle = &this.sidebar_state.scroll_handle;
                    if let Some(item) = active_child_idx.and_then(|idx| handle.bounds_for_item(idx))
                    {
                        let viewport = handle.bounds();
                        let offset = handle.offset();
                        // Direct child bounds need the scroll offset; tiles inside the wrapping
                        // pinned grid are already measured in scrolled window coordinates.
                        let (item_top, item_bottom) = active_pin_bounds
                            .get()
                            .map(|pin: gpui_kit::Bounds<gpui_kit::Pixels>| {
                                (pin.top(), pin.bottom())
                            })
                            .unwrap_or((item.top() + offset.y, item.bottom() + offset.y));
                        if let Some(target_y) = compute_sidebar_focus_scroll_y(
                            f32::from(item_top),
                            f32::from(item_bottom),
                            f32::from(viewport.top()) + top_inset,
                            f32::from(viewport.bottom()) - bottom_inset,
                            f32::from(-offset.y).max(0.0),
                            f32::from(handle.max_offset().y).max(0.0),
                        ) {
                            handle.set_offset(Point {
                                x: offset.x,
                                y: px(-target_y),
                            });
                            cx.notify();
                        }
                    }
                    this.sidebar_state.last_scrolled_key = active_key.clone();
                    this.sidebar_state.last_scrolled_mode = this.sidebar_state.mode;
                });
            })
            .id("sessions-scroll")
            .test_support()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_state.scroll_handle);

        v_flex()
            .id("sidebar-open")
            .test_support()
            .relative()
            .overflow_hidden()
            .w(px(280.0))
            .h_full()
            .bg(theme::bg_sidebar())
            .border_r_1()
            .border_color(theme::border_subtle())
            .when_some(self.sidebar_state.focus_handle.as_ref(), |el, fh| {
                el.track_focus(fh)
            })
            .on_action(cx.listener(|this, _: &CloseOverlay, window, cx| {
                if this.table_modal_state.is_open()
                    || this.active_modal != ActiveModal::None
                    || this.has_mounted_chat_overlay()
                {
                    cx.propagate();
                    return;
                }
                if this.sidebar_state.group_rename.take().is_some() {
                    this.focus_active_surface_default(window, cx);
                    cx.notify();
                } else if this.is_sidebar_rename_mounted() {
                    this.sidebar_state.rename = None;
                    this.focus_active_surface_default(window, cx);
                    cx.notify();
                } else if this.is_sidebar_workspace_draft_mounted() {
                    this.sidebar_state.new_workspace_draft = None;
                    this.focus_active_surface_default(window, cx);
                    cx.notify();
                } else {
                    if this.sidebar_state.rename.is_some() {
                        this.sidebar_state.rename = None;
                    }
                    cx.propagate();
                }
            }))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                this.handle_modifiers_changed(ev, cx);
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let had_rename = this.sidebar_state.rename.is_some();
                let had_draft = this.sidebar_state.new_workspace_draft.is_some();
                this.handle_sidebar_keydown(ev, cx);
                let ended = (had_rename && this.sidebar_state.rename.is_none())
                    || (had_draft && this.sidebar_state.new_workspace_draft.is_none());
                if ended {
                    this.focus_active_surface_default(window, cx);
                }
            }))
            .child(sessions_content)
            .child(
                v_flex()
                    .id("sidebar-top-overlay")
                    .test_support()
                    .absolute()
                    .top_3()
                    .left_3()
                    .right_3()
                    .gap_2()
                    .child(ws_strip)
                    .when_some(
                        self.sidebar_state.new_workspace_draft.as_ref(),
                        |el, draft| {
                            el.child(
                                div()
                                    .id("workspace-name-draft")
                                    .test_support()
                                    .p_2()
                                    .rounded(RADIUS_ROW)
                                    .bg(theme::bg_surface())
                                    .text_sm()
                                    .child(format!("Workspace name: {draft}|")),
                            )
                        },
                    )
                    .when(self.sidebar_state.unread_only, |el| {
                        el.child(
                            div()
                                .id("sidebar-unread-only-pill")
                                .tooltip(|window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(
                                        crate::icons::shortcut_tooltip(
                                            "Show all messages",
                                            "inbox.unread_only",
                                        ),
                                    )
                                    .build(window, cx)
                                })
                                .role(Role::Button)
                                .test_support()
                                .px_2p5()
                                .py_1()
                                .rounded(RADIUS_CHIP)
                                .bg(theme::bg_surface())
                                .border_1()
                                .border_color(theme::accent_blue())
                                .text_xs()
                                .text_color(theme::accent_blue())
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.toggle_unread_only(cx);
                                    }),
                                )
                                .flex()
                                .items_center()
                                .gap_1()
                                .child("UNREAD ONLY")
                                .child(lucide_icon(icons::X, 12.0)),
                        )
                    }),
            )
            .when_some(update_card, |el, card| {
                el.child(div().absolute().bottom_12().left_3().right_3().child(card))
            })
            .child(
                div()
                    .absolute()
                    .bottom_3()
                    .left_3p5()
                    .child(self.render_dev_stats_indicator(false, cx)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "sidebar_tests.rs"]
mod tests;
