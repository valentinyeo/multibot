//! Create / edit room modal: a name field and a checklist of live sessions on one server.
use super::{RoomEditor, RoomsViewState};
use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::state::ActiveModal;
use crate::theme::{self, RADIUS_CHIP, RADIUS_MODAL, RADIUS_ROW};
use gpui_kit::base::TestTextExt;
use gpui_kit::{
    AppContext, Context, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Role, SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Window,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Input, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::workspaces::canonical_session_key;
use multibot_proto::{AgentKind, ClientRequest};

/// One checklist row: a live session, or a member whose session is currently offline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoomCandidate {
    pub session_id: String,
    pub session_key: String,
    pub title: String,
    pub agent: AgentKind,
}

impl RoomsViewState {
    pub(crate) fn editor_valid(&self, name: &str) -> bool {
        !name.trim().is_empty() && self.editor.as_ref().is_some_and(|e| !e.selected.is_empty())
    }
}

impl MultibotView {
    pub(crate) fn open_room_editor(
        &mut self,
        room_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = room_id.as_ref().and_then(|id| {
            let host = self.rooms.open.as_ref()?.host.clone();
            self.find_room(&host, id, cx).map(|room| (host, room))
        });
        let (host, name, selected): (String, String, Vec<String>) = match existing {
            Some((host, room)) => (
                host,
                room.name.clone(),
                room.members.iter().map(|m| m.session_id.clone()).collect(),
            ),
            None => (
                self.rooms
                    .open
                    .as_ref()
                    .map(|o| o.host.clone())
                    .unwrap_or_else(|| self.active_session_host().to_string()),
                String::new(),
                Vec::new(),
            ),
        };
        let room_id = room_id.filter(|_| !name.is_empty());
        let candidates = self.snapshot_room_editor_candidates(&host, room_id.as_deref(), cx);
        let input = self
            .rooms
            .name_input
            .get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("Room name"))
            })
            .clone();
        input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        self.rooms.editor = Some(RoomEditor {
            host,
            room_id,
            selected,
            candidates,
        });
        self.rooms.menu_open = false;
        self.rooms.confirm_delete = false;
        self.palette_state.reset();
        #[cfg(windows)]
        self.hide_browser_pane();
        self.active_modal = ActiveModal::RoomEditor;
        cx.notify();
    }

    pub(crate) fn close_room_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rooms.editor = None;
        if self.active_modal == ActiveModal::RoomEditor {
            self.active_modal = ActiveModal::None;
        }
        self.focus_active_surface_default(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_room_member(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if let Some(editor) = self.rooms.editor.as_mut() {
            if let Some(at) = editor.selected.iter().position(|id| id == session_id) {
                editor.selected.remove(at);
            } else {
                editor.selected.push(session_id.to_string());
            }
            cx.notify();
        }
    }

    pub(crate) fn room_editor_name(&self, cx: &gpui_kit::App) -> String {
        self.rooms
            .name_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default()
    }

    /// Sends `CreateRoom` / `UpdateRoomMembers`. A created room opens when it comes back.
    pub(crate) fn submit_room_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.room_editor_name(cx);
        if !self.rooms.editor_valid(&name) {
            return;
        }
        let Some(editor) = self.rooms.editor.clone() else {
            return;
        };
        let request = match editor.room_id.clone() {
            Some(room_id) => ClientRequest::UpdateRoomMembers {
                room_id,
                name: Some(name.clone()),
                member_session_ids: editor.selected.clone(),
            },
            None => ClientRequest::CreateRoom {
                name: name.clone(),
                member_session_ids: editor.selected.clone(),
            },
        };
        let sent = self
            .tx_for_host(&editor.host)
            .is_some_and(|tx| tx.send(request).is_ok());
        if !sent {
            self.notice = Some(format!("Not connected to {}.", editor.host));
            cx.notify();
            return;
        }
        if editor.room_id.is_none() {
            self.rooms.pending_create = Some((editor.host, name));
        }
        self.close_room_editor(window, cx);
    }

    /// The checklist rows, frozen at open so rows never move under the cursor.
    pub(crate) fn room_editor_candidates(&self) -> &[RoomCandidate] {
        self.rooms
            .editor
            .as_ref()
            .map(|editor| editor.candidates.as_slice())
            .unwrap_or_default()
    }

    /// Live, non-shell sessions on `host` in recency order, then members whose session is offline.
    fn snapshot_room_editor_candidates(
        &self,
        host: &str,
        room_id: Option<&str>,
        cx: &gpui_kit::App,
    ) -> Vec<RoomCandidate> {
        let mut rows: Vec<RoomCandidate> = self
            .session_inputs()
            .into_iter()
            .filter(|s| {
                s.host == host && !s.summary.archived && s.summary.agent != AgentKind::Shell
            })
            .map(|s| RoomCandidate {
                session_id: s.summary.id.clone(),
                title: self
                    .sidebar_state
                    .workspace_store
                    .effective_title(&s.key, &s.summary.title)
                    .to_string(),
                session_key: s.key.clone(),
                agent: s.summary.agent,
            })
            .collect();
        if let Some(room) = room_id.and_then(|id| self.find_room(host, id, cx)) {
            for member in room.members {
                if !rows.iter().any(|r| r.session_id == member.session_id) {
                    rows.push(RoomCandidate {
                        session_key: canonical_session_key(host, member.agent, &member.session_id),
                        session_id: member.session_id,
                        title: member.display_name,
                        agent: member.agent,
                    });
                }
            }
        }
        rows
    }

    pub(crate) fn render_room_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self
            .rooms
            .editor
            .as_ref()
            .is_some_and(|e| e.room_id.is_some());
        let selected = self
            .rooms
            .editor
            .as_ref()
            .map(|e| e.selected.clone())
            .unwrap_or_default();
        let valid = self.rooms.editor_valid(&self.room_editor_name(cx));
        let candidates = self.room_editor_candidates();
        let mut list = v_flex().id("room-editor-members").test_support().gap_0p5();
        if candidates.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(theme::text_muted())
                    .child("No live sessions on this server yet."),
            );
        }
        for candidate in candidates {
            let checked = selected.contains(&candidate.session_id);
            let toggle_id = candidate.session_id.clone();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "room-editor-member-{}",
                        candidate.session_id
                    )))
                    .role(Role::Button)
                    .test_support()
                    .px_3()
                    .py_2()
                    .gap_2p5()
                    .items_center()
                    .rounded(RADIUS_ROW)
                    .when(checked, |el| el.bg(theme::bg_active_row()))
                    .hover(|s| s.bg(theme::bg_hover()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_room_member(&toggle_id, cx);
                    }))
                    .child(
                        div()
                            .size(px(16.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if checked {
                                theme::accent_blue()
                            } else {
                                theme::border_subtle()
                            })
                            .when(checked, |el| {
                                el.child(
                                    lucide_icon(icons::CHECK, 12.0)
                                        .text_color(theme::accent_blue()),
                                )
                            }),
                    )
                    .child(self.render_session_favicon(
                        &candidate.session_key,
                        candidate.agent,
                        "room-editor",
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(theme::text_primary())
                            .child(candidate.title.clone())
                            .test_text(candidate.title.clone()),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded(RADIUS_CHIP)
                            .bg(theme::chip_bg())
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(candidate.agent.label()),
                    ),
            );
        }
        let name_input = self.rooms.name_input.clone();
        div()
            .id("room-editor-backdrop")
            .test_support()
            .absolute()
            .inset_0()
            .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.58))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_room_editor(window, cx)),
            )
            .child(
                v_flex()
                    .id("room-editor-panel")
                    .test_support()
                    .w(px(520.0))
                    .max_w(gpui_kit::relative(1.0))
                    .max_h(gpui_kit::relative(0.9))
                    .rounded(RADIUS_MODAL)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .p_5()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme::text_primary())
                                    .child(if editing { "Edit Room" } else { "New Room" }),
                            )
                            .child(
                                Button::new("room-editor-close")
                                    .xsmall()
                                    .icon(lucide_icon(icons::X, 14.0))
                                    .accessibility_label("Close")
                                    .tooltip("Close")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_room_editor(window, cx);
                                    })),
                            ),
                    )
                    .when_some(name_input, |el, input| {
                        el.child(
                            div()
                                .id("room-editor-name")
                                .test_support()
                                .capture_key_down(cx.listener(
                                    |this, ev: &KeyDownEvent, window, cx| {
                                        let key = ev.keystroke.key.as_str();
                                        if key.eq_ignore_ascii_case("enter") {
                                            this.submit_room_editor(window, cx);
                                        } else if key.eq_ignore_ascii_case("escape") {
                                            this.close_room_editor(window, cx);
                                        } else {
                                            cx.notify();
                                            return;
                                        }
                                        cx.stop_propagation();
                                        window.prevent_default();
                                    },
                                ))
                                .child(Input::new(&input)),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child("Bots in this room. Pick at least one."),
                    )
                    .child(
                        div()
                            .id("room-editor-scroll")
                            .max_h(px(320.0))
                            .overflow_y_scroll()
                            .child(list),
                    )
                    .child(
                        h_flex().justify_end().gap_2().child(
                            Button::new("room-editor-submit")
                                .primary()
                                .rounded(RADIUS_CHIP)
                                .label(if editing { "Save" } else { "Create Room" })
                                .disabled(!valid)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_room_editor(window, cx);
                                })),
                        ),
                    ),
            )
    }
}
