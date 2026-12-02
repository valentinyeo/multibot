//! Rooms: multi-bot group chats hosted by `multibotd` (MBRU-10).
//!
//! The room list lives App-wide in [`SharedAppStore::host_rooms`] so every `Ctrl+N` window
//! shows the same sidebar section. The open room, its thread and the editor modal are per
//! window in [`RoomsViewState`]. The room composer reuses the chat `prompt_input`, so focus,
//! Enter-to-send and the `@mention` picker behave exactly like a normal chat.
#[path = "rooms_editor.rs"]
mod editor;
#[path = "rooms_view.rs"]
mod view;

use crate::app::MultibotView;
use crate::mention_picker::MentionTarget;
use crate::state::{MainSurface, SharedAppStore};
use gpui_kit::{Context, Entity, ScrollHandle, Window, component::input::InputState};
use multibot_core::workspaces::{PaletteCategory, PaletteCommandSpec, canonical_session_key};
use multibot_proto::{AgentKind, ClientRequest, RoomMessage, RoomSummary, ServerEvent};

pub(crate) const ROOM_PLACEHOLDER: &str = "Message room · @mention to target one bot";
pub(crate) const CHAT_PLACEHOLDER: &str = "Message this session · Enter to send";
const ROOM_HISTORY_LIMIT: usize = 200;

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
}

#[derive(Default)]
pub(crate) struct RoomsViewState {
    pub open: Option<OpenRoom>,
    pub messages: Vec<RoomMessage>,
    pub loading: bool,
    pub editor: Option<RoomEditor>,
    pub name_input: Option<Entity<InputState>>,
    /// `(host, name)` of a `CreateRoom` this window sent; its `RoomCreated` opens the room.
    pub pending_create: Option<(String, String)>,
    pub menu_open: bool,
    pub confirm_delete: bool,
    pub scroll_handle: ScrollHandle,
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
            }
            ServerEvent::RoomCreated { room } | ServerEvent::RoomUpdated { room } => {
                let rooms = self.host_rooms.entry(host.to_string()).or_default();
                rooms.retain(|r| r.id != room.id);
                rooms.push(room.clone());
                sort_rooms(rooms);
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
        self.bump_revision();
        true
    }

    pub(crate) fn clear_host_rooms(&mut self, host: &str) {
        self.host_rooms.remove(host);
    }
}

impl MultibotView {
    /// Every room on every connected host, newest activity first.
    pub(crate) fn all_rooms(&self, cx: &gpui_kit::App) -> Vec<(String, RoomSummary)> {
        let Some(store) = cx.try_global::<SharedAppStore>() else {
            return Vec::new();
        };
        let mut rooms: Vec<(String, RoomSummary)> = store
            .host_rooms
            .iter()
            .flat_map(|(host, rooms)| rooms.iter().map(move |r| (host.clone(), r.clone())))
            .collect();
        rooms.sort_by(|(ha, a), (hb, b)| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| ha.cmp(hb))
                .then_with(|| a.id.cmp(&b.id))
        });
        rooms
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
                    self.open_room(host.to_string(), room.id.clone(), cx);
                }
                true
            }
            ServerEvent::RoomDeleted { room_id } => {
                if self.is_room_open(host, room_id) {
                    self.close_room();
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
        if !self.is_room_open(&host, &room_id) {
            self.clear_active_session_view(cx);
            self.rooms.messages.clear();
        }
        self.set_main_surface(MainSurface::Chat);
        self.rooms.open = Some(OpenRoom {
            host: host.clone(),
            room_id: room_id.clone(),
        });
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
                let key = canonical_session_key(&host, m.agent, &m.session_id);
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
        let cwd = self
            .connection
            .host_sessions
            .iter()
            .find(|(h, s)| *h == host && s.id == member.session_id)
            .map(|(_, s)| s)
            .or_else(|| {
                self.connection
                    .sessions
                    .iter()
                    .find(|s| s.id == member.session_id)
            })
            .and_then(|s| s.cwd.clone());
        let harness = RoomHarness {
            host,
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
        let text = self.inputs.prompt_input.read(cx).value().trim().to_string();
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
            self.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.mention_picker_state.close();
            self.slash_picker_state.close();
        } else {
            self.notice = Some("Not connected to this room's server.".into());
        }
        cx.notify();
        true
    }

    /// `@mention` targets inside a room: only its members, keyed by their daemon alias.
    pub(crate) fn room_mention_targets(&self, cx: &gpui_kit::App) -> Option<Vec<MentionTarget>> {
        self.rooms.open.as_ref()?;
        let Some((host, room)) = self.open_room_summary(cx) else {
            return Some(Vec::new());
        };
        Some(
            room.members
                .iter()
                .map(|m| MentionTarget {
                    name: m.alias.clone(),
                    session_key: canonical_session_key(&host, m.agent, &m.session_id),
                    session_id: m.session_id.clone(),
                    detail: format!("{} · {}", m.display_name, m.agent.label()),
                    workspace: room.name.clone(),
                })
                .collect(),
        )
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
