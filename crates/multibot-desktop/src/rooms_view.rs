//! Rooms UI: the shared multi-bot thread.
use super::room_member_host_and_id;
use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::slash_picker::composer_popup;
use crate::theme::{self, RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_ROW};
use gpui_kit::base::TestTextExt;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt,
    component::{
        Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::{InlineToken, Textarea},
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::workspaces::{canonical_session_key, room_session_key};
use multibot_proto::{AgentKind, RoomMessage, RoomSenderKind, RoomSummary};

impl MultibotView {
    fn render_room_member_pill(
        &self,
        host: &str,
        member: &multibot_proto::RoomMember,
        room_name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = self.room_member_target(host, member, room_name);
        let title = target.name.clone();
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
                let tip = format!("Mention {title}");
                move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                }
            })
            .on_click({
                let key = target.session_key.clone();
                let label = format!("@{}", target.name);
                cx.listener(move |this, _, window, cx| {
                    let token = InlineToken::new(key.clone(), label.clone());
                    this.inputs.prompt_input.update(cx, |input, cx| {
                        let value = input.value();
                        input.set_selected_range(value.len()..value.len(), cx);
                        if !value.is_empty() && !value.ends_with(char::is_whitespace) {
                            input.replace(" ", window, cx);
                        }
                        let end = input.value().len();
                        if input
                            .replace_range_with_token(end..end, token, window, cx)
                            .is_ok()
                        {
                            input.replace(" ", window, cx);
                        }
                        input.focus(window, cx);
                    });
                    this.mention_picker_state.close();
                    cx.notify();
                })
            })
            .child(self.render_session_favicon(
                &target.session_key,
                member.agent,
                "room-member",
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .child(title.clone())
                    .test_text(title),
            )
            .into_any_element()
    }

    fn render_room_header(
        &self,
        host: &str,
        room: Option<&RoomSummary>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // An `F2` rename of the room's sidebar row names the open room too.
        let title = room.map_or_else(
            || "Room".to_string(),
            |r| {
                self.sidebar_state
                    .workspace_store
                    .effective_title(&room_session_key(host, &r.id), &r.name)
                    .to_string()
            },
        );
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
        let room_name = room.map(|r| r.name.clone()).unwrap_or_default();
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
                                .child(match room {
                                    Some(r) => self
                                        .render_session_favicon(
                                            &room_session_key(host, &r.id),
                                            AgentKind::Antigravity,
                                            "room-header",
                                        )
                                        .into_any_element(),
                                    None => lucide_icon(icons::USERS, 16.0)
                                        .text_color(theme::text_muted())
                                        .into_any_element(),
                                })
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
                                .map(|m| self.render_room_member_pill(host, m, &room_name, cx))
                                .collect::<Vec<_>>(),
                        ),
                )
            })
            // Deferred so the thread below never paints over the open menu.
            .when_some(menu, |el, menu| el.child(gpui_kit::deferred(menu)))
    }

    /// The live session behind a Room reply's sender badge, or `None` when that bot is gone.
    /// The reply's own agent can be stale (no `sender_agent`, or the session switched
    /// harness since), so fall back to matching the session id on the room's host.
    fn resolve_room_sender_session_key(&self, host: &str, message: &RoomMessage) -> Option<String> {
        let id = message.sender_session_id.as_deref()?;
        if id.is_empty() {
            return None;
        }
        let (member_host, member_id) = room_member_host_and_id(host, id);
        let agent = message.sender_agent.unwrap_or(AgentKind::Claude);
        let candidate = canonical_session_key(member_host, agent, member_id);
        if self.host_for_session_key(&candidate).is_some() {
            return Some(candidate);
        }
        self.session_inputs()
            .into_iter()
            .find(|s| s.host == member_host && s.summary.id == member_id)
            .map(|s| s.key)
    }

    fn render_room_message(
        &self,
        host: &str,
        msg_idx: usize,
        message: &RoomMessage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_human = message.sender_kind == RoomSenderKind::Human;
        let md_id = SharedString::from(format!("room-md-{}", message.id));
        let text = message.text.clone();
        let content = if is_human {
            self.render_user_text(md_id, text, msg_idx, cx)
        } else {
            self.render_markdown_with_actions(md_id, text, msg_idx, cx)
        };
        let body = v_flex()
            .w_full()
            .min_w_0()
            .text_size(px(self.effective_font_size_pt() as f32))
            .text_color(theme::text_primary())
            .child(content)
            .test_text(message.text.clone());
        if is_human {
            return h_flex()
                .id(SharedString::from(format!("room-msg-{}", message.id)))
                .test_support()
                .w_full()
                .justify_end()
                .child(
                    div()
                        .min_w_0()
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
            .map(|id| {
                let (member_host, member_id) = room_member_host_and_id(host, id);
                canonical_session_key(member_host, agent, member_id)
            })
            .unwrap_or_default();
        let target_key = self.resolve_room_sender_session_key(host, message);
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
                    // A bot with a live session opens it; a gone bot stays a plain badge.
                    .when_some(target_key.clone(), |row, target| {
                        let tip = format!("Open {sender}");
                        row.role(Role::Button)
                            .px_1()
                            .py_0p5()
                            .rounded(RADIUS_CHIP)
                            .hover(|s| s.bg(theme::bg_hover()))
                            .cursor_pointer()
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_session_key_with_tracking(&target, false, cx)
                            }))
                    })
                    .child(self.render_session_favicon(
                        target_key.as_deref().unwrap_or(&key),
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
                    .min_w_0()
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
        let pill = h_flex()
            .id("room-composer-pill")
            .test_support()
            .w_full()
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
            );
        // Pickers float above the pill so opening one never shrinks `#room-thread`.
        div().w_full().flex_shrink_0().px_5().pb_4().pt_2().child(
            div()
                .relative()
                .w_full()
                .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                .mx_auto()
                .when_some(self.render_slash_picker(cx), |el, picker| {
                    el.child(composer_popup(picker))
                })
                .when_some(self.render_mention_picker(cx), |el, picker| {
                    el.child(composer_popup(picker))
                })
                .child(pill),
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
        for (msg_idx, message) in self.rooms.messages.iter().enumerate() {
            thread = thread.child(self.render_room_message(&host, msg_idx, message, cx));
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
            .child(self.render_room_composer(cx))
    }
}
