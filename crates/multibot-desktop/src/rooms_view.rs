//! Rooms UI: the sidebar section and the shared multi-bot thread.
use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::theme::{self, RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_ROW};
use gpui_kit::base::TestTextExt;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt,
    component::{
        Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::Textarea,
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::workspaces::canonical_session_key;
use multibot_proto::{AgentKind, RoomMessage, RoomSenderKind, RoomSummary};

fn member_count_label(room: &RoomSummary) -> String {
    room.members.len().to_string()
}

impl MultibotView {
    /// Compact Rooms block for the sidebar; `None` (no header, no spacing) while no room exists.
    pub(crate) fn render_sidebar_rooms(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rooms = self.all_rooms(cx);
        if rooms.is_empty() {
            return None;
        }
        let mut section = v_flex().id("sidebar-rooms").test_support().gap_0p5().child(
            div()
                .id("sidebar-rooms-header")
                .test_support()
                .cursor_pointer()
                .rounded(RADIUS_ROW)
                .hover(|s| s.bg(theme::bg_hover()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_state.workspace_store.rooms_section_collapsed =
                        !this.sidebar_state.workspace_store.rooms_section_collapsed;
                    this.persist_workspace_store_if_enabled();
                    this.sync_workspace_to_shared(cx);
                    cx.notify();
                }))
                .px_2()
                .py_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child("Rooms")
                .test_text("Rooms"),
        );
        if self.sidebar_state.workspace_store.rooms_section_collapsed {
            return Some(section.into_any_element());
        }
        for (host, room) in rooms {
            let active = self.is_room_open(&host, &room.id);
            let count = member_count_label(&room);
            let name = room.name.clone();
            let room_id = room.id.clone();
            section = section.child(
                h_flex()
                    .id(SharedString::from(format!("sidebar-room-{}", room.id)))
                    .role(Role::Button)
                    .test_support()
                    .px_3()
                    .py_2()
                    .gap_2p5()
                    .items_center()
                    .rounded(RADIUS_ROW)
                    .when(active, |el| el.bg(theme::bg_active_row()))
                    .hover(|s| s.bg(theme::bg_hover()))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_room(host.clone(), room_id.clone(), cx);
                        this.focus_active_surface_default(window, cx);
                    }))
                    .child(lucide_icon(icons::USERS, 16.0).text_color(if active {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(theme::text_primary())
                            .child(name.clone())
                            .test_text(name),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "sidebar-room-count-{}",
                                room.id
                            )))
                            .test_support()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded(RADIUS_CHIP)
                            .bg(theme::chip_bg())
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(count.clone())
                            .test_text(count),
                    ),
            );
        }
        Some(section.into_any_element())
    }

    fn render_room_member_pill(
        &self,
        host: &str,
        member: &multibot_proto::RoomMember,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = canonical_session_key(host, member.agent, &member.session_id);
        let alias = member.alias.clone();
        h_flex()
            .id(SharedString::from(format!(
                "room-member-{}",
                member.session_id
            )))
            .role(Role::Button)
            .test_support()
            .h(px(26.0))
            .px_2p5()
            .gap_1p5()
            .items_center()
            .rounded(RADIUS_CHIP)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .hover(|s| s.bg(theme::bg_hover()))
            .cursor_pointer()
            .tooltip({
                let tip = format!("Mention {} (@{})", member.display_name, member.alias);
                move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let current = this.inputs.prompt_input.read(cx).value().to_string();
                let sep = if current.is_empty() || current.ends_with(char::is_whitespace) {
                    ""
                } else {
                    " "
                };
                let next = format!("{current}{sep}@{alias} ");
                this.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value(next, window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            }))
            .child(self.render_session_favicon(&key, member.agent, "room-member"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .child(member.display_name.clone()),
            )
            .into_any_element()
    }

    fn render_room_header(
        &self,
        host: &str,
        room: Option<&RoomSummary>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let title = room.map_or_else(|| "Room".to_string(), |r| r.name.clone());
        let count = room.map_or(0, |r| r.members.len());
        let subtitle = if count == 1 {
            "1 bot".to_string()
        } else {
            format!("{count} bots")
        };
        let menu_button = Button::new("room-menu-btn")
            .small()
            .size(px(32.0))
            .rounded(RADIUS_CHIP)
            .custom(
                ButtonCustomVariant::new(cx)
                    .color(theme::border_subtle())
                    .foreground(theme::text_primary())
                    .hover(theme::bg_hover())
                    .active(theme::bg_active_row()),
            )
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .icon(lucide_icon(icons::MORE_HORIZONTAL, 16.0))
            .accessibility_label("Room menu")
            .tooltip("Room menu")
            .on_click(cx.listener(|this, _, _, cx| {
                this.rooms.menu_open = !this.rooms.menu_open;
                this.rooms.confirm_delete = false;
                cx.notify();
            }));
        let confirm = self.rooms.confirm_delete;
        let menu = self.rooms.menu_open.then(|| {
            v_flex()
                .id("room-menu")
                .test_support()
                .absolute()
                .top(px(44.0))
                .right_5()
                .w(px(220.0))
                .p_1p5()
                .gap_0p5()
                .rounded(RADIUS_ROW)
                .bg(theme::bg_surface())
                .border_1()
                .border_color(theme::border_subtle())
                .child(
                    h_flex()
                        .id("room-menu-edit")
                        .role(Role::Button)
                        .test_support()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .rounded(RADIUS_ROW)
                        .hover(|s| s.bg(theme::bg_hover()))
                        .cursor_pointer()
                        .text_sm()
                        .text_color(theme::text_primary())
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(open) = this.rooms.open.clone() {
                                this.open_room_editor(Some(open.room_id), window, cx);
                            }
                        }))
                        .child(lucide_icon(icons::PENCIL, 14.0).text_color(theme::text_muted()))
                        .child("Edit Room Members"),
                )
                .child(
                    h_flex()
                        .id("room-menu-delete")
                        .role(Role::Button)
                        .test_support()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .rounded(RADIUS_ROW)
                        .hover(|s| s.bg(theme::bg_hover()))
                        .cursor_pointer()
                        .text_sm()
                        .text_color(theme::danger_text())
                        .on_click(cx.listener(|this, _, _, cx| this.delete_open_room(cx)))
                        .child(lucide_icon(icons::TRASH_2, 14.0))
                        .child(if confirm {
                            "Click again to delete"
                        } else {
                            "Delete Room"
                        }),
                )
        });
        let members = room.map(|r| r.members.clone()).unwrap_or_default();
        v_flex()
            .id("room-header")
            .test_support()
            .relative()
            .w_full()
            .px_5()
            .pt_3()
            .pb_2()
            .gap_2()
            .items_center()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .child(div().w(px(32.0)).flex_shrink_0())
                    .child(
                        h_flex().flex_1().min_w_0().justify_center().child(
                            h_flex()
                                .id("room-header-pill")
                                .test_support()
                                .h(px(32.0))
                                .px_4()
                                .gap_2()
                                .items_center()
                                .max_w_full()
                                .rounded(RADIUS_CHIP)
                                .bg(theme::bg_surface())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .child(
                                    lucide_icon(icons::USERS, 16.0).text_color(theme::text_muted()),
                                )
                                .child(
                                    div()
                                        .id("room-header-title")
                                        .test_support()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .text_color(theme::text_primary())
                                        .child(title.clone())
                                        .test_text(title),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child(subtitle),
                                ),
                        ),
                    )
                    .child(menu_button),
            )
            .when(!members.is_empty(), |el| {
                el.child(
                    h_flex()
                        .id("room-members")
                        .test_support()
                        .flex_wrap()
                        .justify_center()
                        .gap_1p5()
                        .children(
                            members
                                .iter()
                                .map(|m| self.render_room_member_pill(host, m, cx))
                                .collect::<Vec<_>>(),
                        ),
                )
            })
            // Deferred so the thread below never paints over the open menu.
            .when_some(menu, |el, menu| el.child(gpui_kit::deferred(menu)))
    }

    fn render_room_message(&self, host: &str, message: &RoomMessage) -> AnyElement {
        let text = message.text.clone();
        let body = div()
            .text_sm()
            .text_color(theme::text_primary())
            .child(text.clone())
            .test_text(text);
        if message.sender_kind == RoomSenderKind::Human {
            return h_flex()
                .id(SharedString::from(format!("room-msg-{}", message.id)))
                .test_support()
                .w_full()
                .justify_end()
                .child(
                    div()
                        .max_w(gpui_kit::relative(0.8))
                        .px_4()
                        .py_2p5()
                        .rounded(RADIUS_BUBBLE)
                        .bg(theme::bg_user_bubble())
                        .child(body),
                )
                .into_any_element();
        }
        let agent = message.sender_agent.unwrap_or(AgentKind::Claude);
        let key = message
            .sender_session_id
            .as_deref()
            .map(|id| canonical_session_key(host, agent, id))
            .unwrap_or_default();
        let sender = message.sender_name.clone();
        v_flex()
            .id(SharedString::from(format!("room-msg-{}", message.id)))
            .test_support()
            .w_full()
            .items_start()
            .gap_1()
            .child(
                h_flex()
                    .id(SharedString::from(format!("room-sender-{}", message.id)))
                    .test_support()
                    .gap_1p5()
                    .items_center()
                    .child(self.render_session_favicon(
                        &key,
                        agent,
                        &format!("room-msg-{}", message.id),
                    ))
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded(RADIUS_CHIP)
                            .bg(theme::chip_bg())
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_secondary())
                            .child(sender.clone())
                            .test_text(sender),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(agent.label()),
                    ),
            )
            .child(
                div()
                    .max_w(gpui_kit::relative(0.9))
                    .px_4()
                    .py_2p5()
                    .rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(body),
            )
            .into_any_element()
    }

    fn render_room_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().w_full().flex_shrink_0().px_5().pb_4().pt_2().child(
            h_flex()
                .id("room-composer-pill")
                .test_support()
                .w_full()
                .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                .mx_auto()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded(px(20.0))
                .bg(theme::bg_surface())
                .border_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .id("room-prompt-input")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .child(Textarea::new(&self.inputs.prompt_input).appearance(false)),
                )
                .child(
                    Button::new("room-send")
                        .small()
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .foreground(theme::control_fg())
                                .hover(theme::control_hover())
                                .active(theme::control_hover()),
                        )
                        .size(px(32.0))
                        .rounded(RADIUS_CHIP)
                        .bg(theme::control_bg())
                        .text_color(theme::control_fg())
                        .icon(lucide_icon(icons::ARROW_UP, 16.0))
                        .accessibility_label("Send to room")
                        .tooltip("Send to room")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send_room_message(window, cx);
                        })),
                ),
        )
    }

    pub(crate) fn render_room_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self
            .rooms
            .open
            .as_ref()
            .map(|o| o.host.clone())
            .unwrap_or_default();
        let room = self.open_room_summary(cx).map(|(_, room)| room);
        let mut thread = v_flex()
            .w_full()
            .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
            .mx_auto()
            .px_5()
            .py_4()
            .gap_4();
        if self.rooms.messages.is_empty() {
            let hint = if self.rooms.loading {
                "Loading room…"
            } else {
                "No messages yet. Say hi, or @mention one bot."
            };
            thread = thread.child(
                div()
                    .id("room-empty")
                    .test_support()
                    .w_full()
                    .py_8()
                    .text_center()
                    .text_sm()
                    .text_color(theme::text_muted())
                    .child(hint),
            );
        }
        for message in &self.rooms.messages {
            thread = thread.child(self.render_room_message(&host, message));
        }
        let panel = v_flex()
            .id("room-panel")
            .when_some(self.chat_state.focus_handle.as_ref(), |el, fh| {
                el.track_focus(fh)
            })
            .flex_1()
            .h_full()
            .min_w_0();
        let panel = self.register_chat_actions(panel, cx).test_support();
        panel
            .child(self.render_room_header(&host, room.as_ref(), cx))
            .child(
                div()
                    .id("room-thread")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.rooms.scroll_handle)
                    .child(thread),
            )
            .when_some(self.render_slash_picker(cx), |el, picker| el.child(picker))
            .when_some(self.render_mention_picker(cx), |el, picker| {
                el.child(picker)
            })
            .child(self.render_room_composer(cx))
    }
}
