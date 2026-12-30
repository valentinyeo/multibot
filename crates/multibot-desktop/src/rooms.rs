//! Rooms: multi-bot group chats hosted by `multibotd` (MBRU-10).
//!
//! The room list lives App-wide in [`SharedAppStore::host_rooms`]. Each window projects every
//! room into a sidebar chat row keyed by [`room_session_key`], so rooms sort, pin, group, move
//! between workspaces and take `Ctrl+Tab` / `Ctrl+1..9` like any chat. The open room, its
//! thread and the editor modal are per window in [`RoomsViewState`]. The room composer reuses
//! the chat `prompt_input`, so focus, Enter-to-send and the `@mention` picker behave exactly
//! like a normal chat.
#[path = "rooms_editor.rs"]
mod editor;
#[path = "rooms_view.rs"]
mod view;

use crate::app::MultibotView;
use crate::mention_picker::{MentionTarget, mention_detail};
use crate::state::{MainSurface, SharedAppStore};
pub(crate) use editor::RoomCandidate;
use gpui_kit::{Context, Entity, ScrollHandle, Window, component::input::InputState};
use multibot_core::workspaces::{
    PaletteCategory, PaletteCommandSpec, WorkspaceStore, canonical_session_key, room_session_key,
};
use multibot_proto::{
    AgentKind, ClientRequest, RoomMember, RoomMessage, RoomSummary, ServerEvent,
    SessionSummary,
};
use std::collections::HashMap;

/// Longest room name `multibotd` accepts (`crates/multibotd/src/rooms.rs`).
const MAX_ROOM_NAME_LEN: usize = 256;

/// Trims `raw` into a name `multibotd` will accept, or `None` when it cannot take one.
/// Mirrors the server rule so the desktop never sends a name the daemon drops.
pub(crate) fn clean_room_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ROOM_NAME_LEN
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) const ROOM_PLACEHOLDER: &str = "Message room · @mention to target one bot";
pub(crate) const CHAT_PLACEHOLDER: &str = "Message this session · Enter to send";
const ROOM_HISTORY_LIMIT: usize = 200;

/// The server and bare session id behind a room member. A member on another VPS is stored as
/// `"<peer host>:<session id>"`; a bare id belongs to the host that owns the room.
pub(crate) fn room_member_host_and_id<'a>(
    room_host: &'a str,
    member_session_id: &'a str,
) -> (&'a str, &'a str) {
    if let Some((host, inner)) = member_session_id.split_once(':')
        && !host.trim().is_empty()
        && !inner.is_empty()
    {
        (host, inner)
    } else {
        (room_host, member_session_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenRoom {
    pub host: String,
    pub room_id: String,
}

/// The harness whose slash commands and skills the room composer offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoomHarness {
    pub host: String,
    pub agent: AgentKind,
    pub cwd: Option<String>,
}

/// Create (`room_id == None`) or edit draft for the room modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoomEditor {
    pub host: String,
    pub room_id: Option<String>,
    pub selected: Vec<String>,
    /// Checklist rows, snapshotted on open so live session updates never reorder them.
    pub candidates: Vec<RoomCandidate>,
}

/// A room projected into a sidebar chat row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RoomSidebarItem {
    /// Raw host label, as `host_rooms` and `tx_for_host` key it (the sidebar key is normalized).
    pub host: String,
    pub key: String,
    pub summary: SessionSummary,
    pub member_count: usize,
}

impl RoomSidebarItem {
    fn new(host: &str, room: &RoomSummary) -> Self {
        Self {
            host: host.to_string(),
            key: room_session_key(host, &room.id),
            summary: SessionSummary {
                id: room.id.clone(),
                agent: room
                    .members
                    .first()
                    .map_or(AgentKind::Antigravity, |m| m.agent),
                title: room.name.clone(),
                updated_at_ms: i64::try_from(room.updated_at_ms).unwrap_or(i64::MAX),
                last_assistant_preview: room.last_preview.clone(),
                ..SessionSummary::default()
            },
            member_count: room.members.len(),
        }
    }
}

/// Every room on every host as sidebar rows, newest activity first.
fn room_sidebar_items(host_rooms: &HashMap<String, Vec<RoomSummary>>) -> Vec<RoomSidebarItem> {
    let mut items: Vec<RoomSidebarItem> = host_rooms
        .iter()
        .flat_map(|(host, rooms)| rooms.iter().map(|room| RoomSidebarItem::new(host, room)))
        .collect();
    items.sort_by(|a, b| {
        b.summary
            .updated_at_ms
            .cmp(&a.summary.updated_at_ms)
            .then_with(|| a.key.cmp(&b.key))
    });
    items
}

/// Places each room in the workspace its member bots belong to. Returns `true` on any move.
pub(crate) fn place_rooms_with_members(
    store: &mut WorkspaceStore,
    host_rooms: &HashMap<String, Vec<RoomSummary>>,
) -> bool {
    let mut changed = false;
    for (host, rooms) in host_rooms {
        for room in rooms {
            let members: Vec<String> = room
                .members
                .iter()
                .map(|m| {
                    let (member_host, id) = room_member_host_and_id(host, &m.session_id);
                    canonical_session_key(member_host, m.agent, id)
                })
                .collect();
            changed |= store.reconcile_room_workspace(&room_session_key(host, &room.id), &members);
        }
    }
    changed
}

#[derive(Default)]
pub(crate) struct RoomsViewState {
    pub open: Option<OpenRoom>,
    /// Rooms as sidebar chat rows, rebuilt from [`SharedAppStore::host_rooms`] on each sync.
    pub sidebar_items: Vec<RoomSidebarItem>,
    pub messages: Vec<RoomMessage>,
    pub loading: bool,
    pub editor: Option<RoomEditor>,
    pub name_input: Option<Entity<InputState>>,
    /// Filters the editor checklist by session title, agent or session id.
    pub search_input: Option<Entity<InputState>>,
    /// `(host, name)` of a `CreateRoom` this window sent; its `RoomCreated` opens the room.
    pub pending_create: Option<(String, String)>,
    pub menu_open: bool,
    pub confirm_delete: bool,
    pub scroll_handle: ScrollHandle,
    /// Keeps the editor checklist's scroll position while the modal stays open.
    pub editor_scroll_handle: ScrollHandle,
    /// Set by [`MultibotView::sync_room_harness`]; its commands were last requested.
    pub harness: Option<RoomHarness>,
    /// Whether the shared composer currently shows the room placeholder.
    placeholder_is_room: bool,
}

pub(crate) fn is_room_palette_command(id: &str) -> bool {
    matches!(
        id,
        "pal-cmd-new-room" | "pal-cmd-edit-room" | "pal-cmd-delete-room"
    )
}

fn sort_rooms(rooms: &mut [RoomSummary]) {
    rooms.sort_by(|a, b| {
        b.updated_at_ms
            .cmp(&a.updated_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
}

impl SharedAppStore {
    /// Applies a room list event from `host`. Returns `false` for every other event.
    pub(crate) fn apply_room_event(&mut self, host: &str, event: &ServerEvent) -> bool {
        match event {
            ServerEvent::Rooms { rooms } => {
                let mut rooms = rooms.clone();
                sort_rooms(&mut rooms);
                self.host_rooms.insert(host.to_string(), rooms);
                self.reconcile_room_title_overrides(host);
            }
            ServerEvent::RoomCreated { room } | ServerEvent::RoomUpdated { room } => {
                let rooms = self.host_rooms.entry(host.to_string()).or_default();
                rooms.retain(|r| r.id != room.id);
                rooms.push(room.clone());
                sort_rooms(rooms);
                // The server name wins: a stale local sidebar title must never shadow it.
                self.clear_room_title_override(host, &room.id);
            }
            ServerEvent::RoomDeleted { room_id } => {
                if let Some(rooms) = self.host_rooms.get_mut(host) {
                    rooms.retain(|r| r.id != *room_id);
                }
            }
            ServerEvent::RoomMessageAppend { room_id, message } => {
                let Some(rooms) = self.host_rooms.get_mut(host) else {
                    return false;
                };
                let Some(room) = rooms.iter_mut().find(|r| r.id == *room_id) else {
                    return false;
                };
                room.message_count = room.message_count.saturating_add(1);
                room.updated_at_ms = room.updated_at_ms.max(message.timestamp_ms);
                let preview: String = message.text.trim().chars().take(120).collect();
                if !preview.is_empty() {
                    room.last_preview = Some(preview);
                }
                sort_rooms(rooms);
            }
            _ => return false,
        }
        if !matches!(event, ServerEvent::RoomMessageAppend { .. }) {
            self.reconcile_room_workspaces();
        }
        self.bump_revision();
        true
    }

    pub(crate) fn clear_host_rooms(&mut self, host: &str) {
        self.host_rooms.remove(host);
    }

    /// Drops a room's local sidebar title override so `room.name` shows again. Saves the store
    /// when one went away and disk persistence is on.
    fn clear_room_title_override(&mut self, host: &str, room_id: &str) -> bool {
        let removed = self
            .workspace_store
            .session_titles
            .remove(&room_session_key(host, room_id))
            .is_some();
        if removed {
            self.save_workspace_store();
        }
        removed
    }

    /// Writes the shared workspace store when this build persists to disk.
    fn save_workspace_store(&self) {
        if self.persist_to_disk {
            let _ = crate::workspace_persistence::save(&self.workspace_store);
        }
    }

    /// Sends every local room title override to `multibotd` as the room's name, then clears it, so
    /// one room name lives on the server (MBRU-426). An override whose send fails or that has no
    /// connection yet stays put and retries on the next room list.
    fn reconcile_room_title_overrides(&mut self, host: &str) -> bool {
        let tx = self
            .host_connections
            .get(host)
            .and_then(|c| c.daemon_tx.clone())
            .or_else(|| self.daemon_tx.clone());
        let rooms: Vec<RoomSummary> = self.host_rooms.get(host).cloned().unwrap_or_default();
        let mut changed = false;
        for room in rooms {
            let key = room_session_key(host, &room.id);
            let Some(title) = self
                .workspace_store
                .session_titles
                .get(&key)
                .map(|entry| entry.title.clone())
            else {
                continue;
            };
            let pending = clean_room_name(&title).filter(|clean| *clean != room.name);
            if let Some(clean) = pending {
                let Some(tx) = tx.as_ref() else {
                    continue;
                };
                let sent = tx
                    .send(ClientRequest::UpdateRoomMembers {
                        room_id: room.id.clone(),
                        name: Some(clean.clone()),
                        member_session_ids: room
                            .members
                            .iter()
                            .map(|m| m.session_id.clone())
                            .collect(),
                    })
                    .is_ok();
                if !sent {
                    continue;
                }
                if let Some(rooms) = self.host_rooms.get_mut(host)
                    && let Some(stored) = rooms.iter_mut().find(|r| r.id == room.id)
                {
                    stored.name = clean;
                }
            }
            self.workspace_store.session_titles.remove(&key);
            changed = true;
        }
        if changed {
            self.save_workspace_store();
        }
        changed
    }

    /// Places rooms in their members' workspace and saves the store when one moved.
    pub(crate) fn reconcile_room_workspaces(&mut self) -> bool {
        let changed = place_rooms_with_members(&mut self.workspace_store, &self.host_rooms);
        if changed {
            self.save_workspace_store();
        }
        changed
    }
}

impl MultibotView {
    /// Rebuilds the room rows from the App store. Returns `true` when they changed.
    pub(crate) fn sync_room_sidebar_items(&mut self, cx: &gpui_kit::App) -> bool {
        let Some(store) = cx.try_global::<SharedAppStore>() else {
            return false;
        };
        let items = room_sidebar_items(&store.host_rooms);
        if self.rooms.sidebar_items == items {
            return false;
        }
        self.rooms.sidebar_items = items;
        true
    }

    pub(crate) fn room_sidebar_item(&self, key: &str) -> Option<&RoomSidebarItem> {
        self.rooms.sidebar_items.iter().find(|item| item.key == key)
    }

    /// Sidebar key of the open room, if any.
    pub(crate) fn open_room_key(&self) -> Option<String> {
        self.rooms
            .open
            .as_ref()
            .map(|open| room_session_key(&open.host, &open.room_id))
    }

    /// Opens the room behind a sidebar key with the same bookkeeping as opening a chat.
    /// Returns `false` when `key` is not a known room.
    pub(crate) fn open_room_key_with_tracking(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(item) = self.room_sidebar_item(key).cloned() else {
            return false;
        };
        self.track_sidebar_open(key, &item.summary);
        self.inbox_state.step_index = None;
        self.inbox_state.step_order.clear();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        self.open_room(item.host, item.summary.id, cx);
        true
    }

    pub(crate) fn find_room(
        &self,
        host: &str,
        room_id: &str,
        cx: &gpui_kit::App,
    ) -> Option<RoomSummary> {
        cx.try_global::<SharedAppStore>()?
            .host_rooms
            .get(host)?
            .iter()
            .find(|r| r.id == room_id)
            .cloned()
    }

    pub(crate) fn open_room_summary(&self, cx: &gpui_kit::App) -> Option<(String, RoomSummary)> {
        let open = self.rooms.open.as_ref()?;
        self.find_room(&open.host, &open.room_id, cx)
            .map(|room| (open.host.clone(), room))
    }

    pub(crate) fn is_room_open(&self, host: &str, room_id: &str) -> bool {
        self.rooms
            .open
            .as_ref()
            .is_some_and(|o| o.host == host && o.room_id == room_id)
    }

    /// Per-window reaction to a room event; the App store already holds the room list.
    /// Returns `true` when this window must redraw.
    pub(crate) fn on_room_event(
        &mut self,
        host: &str,
        event: &ServerEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            ServerEvent::Rooms { .. } | ServerEvent::RoomUpdated { .. } => {
                self.sync_room_harness(cx);
                true
            }
            ServerEvent::RoomCreated { room } => {
                let mine = self
                    .rooms
                    .pending_create
                    .as_ref()
                    .is_some_and(|(h, name)| h == host && *name == room.name);
                if mine {
                    self.rooms.pending_create = None;
                    self.record_view_keeping_unread(&room_session_key(host, &room.id), cx);
                    self.open_room(host.to_string(), room.id.clone(), cx);
                }
                true
            }
            ServerEvent::RoomDeleted { room_id } => {
                if self.is_room_open(host, room_id) {
                    self.close_room();
                    self.sync_terminal_active_scope();
                    self.notice = Some("Room deleted.".into());
                }
                true
            }
            ServerEvent::RoomHistory { room_id, messages } => {
                if !self.is_room_open(host, room_id) {
                    return false;
                }
                let mut messages = messages.clone();
                messages.sort_by_key(|m| m.seq);
                messages.dedup_by(|a, b| a.id == b.id);
                self.rooms.messages = messages;
                self.rooms.loading = false;
                self.rooms.scroll_handle.scroll_to_bottom();
                true
            }
            ServerEvent::RoomMessageAppend { room_id, message } => {
                if self.is_room_open(host, room_id)
                    && !self.rooms.messages.iter().any(|m| m.id == message.id)
                {
                    let at = self
                        .rooms
                        .messages
                        .partition_point(|m| m.seq <= message.seq);
                    self.rooms.messages.insert(at, message.clone());
                    self.rooms.scroll_handle.scroll_to_bottom();
                }
                true
            }
            _ => false,
        }
    }

    /// Shows a room in the main column and asks its server for the thread.
    pub(crate) fn open_room(&mut self, host: String, room_id: String, cx: &mut Context<Self>) {
        self.cancel_frequent_dwell();
        self.remember_departed_item(Some(&room_session_key(&host, &room_id)));
        if !self.is_room_open(&host, &room_id) {
            self.clear_active_session_view(cx);
            self.rooms.messages.clear();
        }
        self.set_main_surface(MainSurface::Chat);
        self.rooms.open = Some(OpenRoom {
            host: host.clone(),
            room_id: room_id.clone(),
        });
        self.sync_terminal_active_scope();
        self.rooms.loading = true;
        self.rooms.menu_open = false;
        self.rooms.confirm_delete = false;
        if let Some(tx) = self.tx_for_host(&host) {
            let _ = tx.send(ClientRequest::GetRoomHistory {
                room_id,
                limit: Some(ROOM_HISTORY_LIMIT),
            });
        }
        self.sync_room_harness(cx);
        self.focus.pending_focus_input = true;
        cx.notify();
    }

    /// Re-lists rooms on every connected host (`Ctrl+K` → Refresh).
    pub(crate) fn refresh_rooms_all_hosts(&self) {
        if self.connection.host_txs.is_empty() {
            if let Some(tx) = self.connection.daemon_tx.as_ref() {
                let _ = tx.send(ClientRequest::ListRooms);
            }
            return;
        }
        for tx in self.connection.host_txs.values() {
            let _ = tx.send(ClientRequest::ListRooms);
        }
    }

    pub(crate) fn close_room(&mut self) {
        self.rooms.open = None;
        self.rooms.messages.clear();
        self.rooms.loading = false;
        self.rooms.menu_open = false;
        self.rooms.confirm_delete = false;
        self.rooms.harness = None;
    }

    /// Resolves the open room's composer harness: the one `@mention`ed member, else the
    /// first member. Asks the room's host for that harness's slash commands and skills
    /// whenever the harness or its project folder changes.
    pub(crate) fn sync_room_harness(&mut self, cx: &gpui_kit::App) {
        let Some((host, room)) = self.open_room_summary(cx) else {
            return;
        };
        let input = self.inputs.prompt_input.read(cx);
        let mentioned: Vec<_> = room
            .members
            .iter()
            .filter(|m| {
                let (member_host, id) = room_member_host_and_id(&host, &m.session_id);
                let key = canonical_session_key(member_host, m.agent, id);
                input
                    .tokens()
                    .iter()
                    .any(|span| span.token().id().as_ref() == key)
            })
            .collect();
        let Some(member) = (match mentioned.as_slice() {
            [only] => Some(*only),
            _ => room.members.first(),
        }) else {
            return;
        };
        let (member_host, member_id) = room_member_host_and_id(&host, &member.session_id);
        let cwd = self
            .connection
            .host_sessions
            .iter()
            .find(|(h, s)| h == member_host && s.id == member_id)
            .map(|(_, s)| s)
            .or_else(|| self.connection.sessions.iter().find(|s| s.id == member_id))
            .and_then(|s| s.cwd.clone());
        let harness = RoomHarness {
            host: member_host.to_string(),
            agent: member.agent,
            cwd,
        };
        if self.rooms.harness.as_ref() == Some(&harness) {
            return;
        }
        if harness.agent != AgentKind::Shell
            && let Some(tx) = self.tx_for_host(&harness.host)
        {
            let _ = tx.send(ClientRequest::ListCommands {
                agent: harness.agent,
                cwd: harness.cwd.clone(),
            });
        }
        self.rooms.harness = Some(harness);
    }

    /// Keeps the shared composer placeholder in step with the room view (needs a Window).
    pub(crate) fn sync_room_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let room = self.rooms.open.is_some();
        if room == self.rooms.placeholder_is_room {
            return;
        }
        self.rooms.placeholder_is_room = room;
        let text = if room {
            ROOM_PLACEHOLDER
        } else {
            CHAT_PLACEHOLDER
        };
        self.inputs
            .prompt_input
            .update(cx, |input, cx| input.set_placeholder(text, window, cx));
    }

    /// Sends the composer text to the open room. Returns `false` when no room is open.
    pub(crate) fn send_room_message(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.rooms.open.clone() else {
            return false;
        };
        // Picked mentions go out as `@Name{session_id}`, like a normal chat send.
        let text = self.bound_mention_prompt(cx).trim().to_string();
        if text.is_empty() {
            return true;
        }
        let sent = self.tx_for_host(&open.host).is_some_and(|tx| {
            tx.send(ClientRequest::SendRoomMessage {
                room_id: open.room_id,
                text,
            })
            .is_ok()
        });
        if sent {
            self.record_sent_slash_commands(self.active_composer_agent(), cx);
            self.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.chat_state.quoted_snippets.clear();
            self.mention_picker_state.close();
            self.slash_picker_state.close();
        } else {
            self.notice = Some("Not connected to this room's server.".into());
        }
        cx.notify();
        true
    }

    /// `@mention` targets inside a room: only its members, shown like any chat mention.
    pub(crate) fn room_mention_targets(&self, cx: &gpui_kit::App) -> Option<Vec<MentionTarget>> {
        self.rooms.open.as_ref()?;
        let Some((host, room)) = self.open_room_summary(cx) else {
            return Some(Vec::new());
        };
        Some(
            room.members
                .iter()
                .map(|m| self.room_member_target(&host, m, &room.name))
                .collect(),
        )
    }

    /// A room member as a mention: its `F2` title and chat detail line, with the daemon alias
    /// and member name kept as aliases so older `@ht-flags-lead` text still resolves.
    pub(crate) fn room_member_target(
        &self,
        host: &str,
        member: &RoomMember,
        room_name: &str,
    ) -> MentionTarget {
        let (member_host, member_id) = room_member_host_and_id(host, &member.session_id);
        let key = canonical_session_key(member_host, member.agent, member_id);
        let live = self.find_session_by_key(&key);
        let title = live.as_ref().map_or(&member.display_name, |s| &s.title);
        let mut name = self.mention_name(&key, title);
        if name.is_empty() {
            name = member.alias.clone();
        }
        let aliases = [&member.alias, &member.display_name]
            .into_iter()
            .filter(|a| !a.is_empty() && **a != name)
            .cloned()
            .collect();
        MentionTarget {
            detail: mention_detail(
                member.agent,
                live.as_ref().and_then(|s| s.cwd.as_deref()),
                member_host,
            ),
            workspace: self
                .mention_workspace(&key)
                .or_else(|| live.and_then(|s| s.workspace))
                .unwrap_or_else(|| room_name.to_string()),
            name,
            session_key: key,
            session_id: member.session_id.clone(),
            aliases,
        }
    }

    pub(crate) fn delete_open_room(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.rooms.open.clone() else {
            return;
        };
        if !self.rooms.confirm_delete {
            self.rooms.confirm_delete = true;
            cx.notify();
            return;
        }
        self.rooms.menu_open = false;
        self.rooms.confirm_delete = false;
        if let Some(tx) = self.tx_for_host(&open.host) {
            let _ = tx.send(ClientRequest::DeleteRoom {
                room_id: open.room_id,
            });
        }
        cx.notify();
    }

    pub(crate) fn room_palette_commands(&self) -> Vec<PaletteCommandSpec> {
        let mut cmds = vec![PaletteCommandSpec {
            id: "pal-cmd-new-room".into(),
            label: "Rooms: New Room".into(),
            chord: String::new(),
            category: PaletteCategory::Sessions,
            destructive: false,
            aliases: ["new room", "room", "group chat", "multi bot", "bots"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            tab_context: false,
            global: true,
        }];
        if self.rooms.open.is_some() {
            for (id, label, destructive) in [
                ("pal-cmd-edit-room", "Rooms: Edit Room Members", false),
                ("pal-cmd-delete-room", "Rooms: Delete Room", true),
            ] {
                cmds.push(PaletteCommandSpec {
                    id: id.into(),
                    label: label.into(),
                    chord: String::new(),
                    category: PaletteCategory::Sessions,
                    destructive,
                    aliases: vec!["room".into()],
                    tab_context: false,
                    global: true,
                });
            }
        }
        cmds
    }

    /// Runs a room palette command. Returns `false` for ids it does not own.
    pub(crate) fn run_room_palette_command(
        &mut self,
        id: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        match id {
            "pal-cmd-new-room" => {
                if let Some(window) = window {
                    self.open_room_editor(None, window, cx);
                }
            }
            "pal-cmd-edit-room" => {
                if let Some(window) = window
                    && let Some(open) = self.rooms.open.clone()
                {
                    self.open_room_editor(Some(open.room_id), window, cx);
                }
            }
            "pal-cmd-delete-room" => {
                self.rooms.confirm_delete = true;
                self.delete_open_room(cx);
            }
            _ => return false,
        }
        true
    }
}
