use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::theme::{self, RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_MODAL, RADIUS_ROW};
use gpui_kit::{
    AnyElement, App, Context, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, TestSupportExt,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        label::Label,
        tooltip::Tooltip,
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::voice_call::{VoiceCallTurn, VoiceTurnRole};
use multibot_core::workspaces::canonical_session_key;

const EMPTY_DRAWER_HINT: &str = "Speak naturally. Say any session's name to check or message it.";

impl MultibotView {
    /// The floating call pill and its drawers. Returns nothing while no call is live, so an
    /// idle window pays no layout cost and runs no timers.
    pub(crate) fn render_voice_call_overlay(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.voice_call.phase.is_active() {
            return None;
        }
        // ScrollHandle scrolls to the bottom when the tracked element lays out, so the request
        // lands against the new turn's height instead of the previous frame's scroll max.
        if self.voice_call.drawer_open && self.voice_call.drawer_scroll_to_bottom {
            self.voice_call.drawer_scroll.scroll_to_bottom();
            self.voice_call.drawer_scroll_to_bottom = false;
        }
        let call = &self.voice_call;
        Some(
            div()
                .absolute()
                .top(px(52.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    v_flex()
                        .items_center()
                        .gap_2()
                        .child(self.render_voice_call_pill(cx))
                        .when(call.settings_open, |el| {
                            el.child(self.render_voice_call_settings(cx))
                        })
                        .when(call.drawer_open, |el| {
                            el.child(self.render_voice_call_drawer(cx))
                        }),
                )
                .into_any_element(),
        )
    }

    fn render_voice_call_pill(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let call = &self.voice_call;
        let title = call.target_session_title.clone();
        let target_tooltip = format!("Talking to {title} · {}", call.phase_text());
        let favicon = self.voice_call_target().and_then(|(host, session)| {
            self.render_session_favicon_image(
                &canonical_session_key(&host, session.agent, &session.id),
                "voice-call",
                16.0,
            )
        });
        let muted = call.muted;
        h_flex()
            .id("voice-call-pill")
            .test_support()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .h(px(44.0))
            .px(px(6.0))
            .gap(px(6.0))
            .items_center()
            .rounded(RADIUS_CHIP)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .shadow_lg()
            .child(
                div()
                    .id("voice-call-target")
                    .test_support()
                    .size(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(RADIUS_CHIP)
                    .bg(theme::control_bg())
                    .tooltip(move |window, cx| {
                        Tooltip::new(target_tooltip.clone()).build(window, cx)
                    })
                    .child(favicon.unwrap_or_else(|| {
                        lucide_icon(icons::BOT, 16.0)
                            .text_color(theme::text_secondary())
                            .into_any_element()
                    })),
            )
            .child(
                h_flex()
                    .id("voice-call-dots")
                    .test_support()
                    .h(px(20.0))
                    .px_1()
                    .gap(px(3.0))
                    .items_center()
                    .children(call.levels.iter().enumerate().map(|(i, &level)| {
                        div()
                            .id(gpui_kit::SharedString::from(format!("voice-call-dot-{i}")))
                            .test_support()
                            .w(px(5.0))
                            .h(px(5.0 + level * 13.0))
                            .rounded(RADIUS_CHIP)
                            .bg(if level > 0.05 {
                                theme::call_dot_active()
                            } else {
                                theme::call_dot_idle()
                            })
                    })),
            )
            .child(
                div()
                    .id("voice-call-phase")
                    .test_support()
                    .min_w(px(64.0))
                    .child(
                        Label::new(call.phase_text())
                            .text_xs()
                            .text_color(theme::text_muted()),
                    ),
            )
            .child(
                pill_button("voice-call-settings-btn", call.settings_open, cx)
                    .icon(lucide_icon(icons::SETTINGS, 15.0))
                    .accessibility_label("Call settings")
                    .tooltip("Call settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.voice_call.settings_open = !this.voice_call.settings_open;
                        cx.notify();
                    })),
            )
            .child(
                pill_button("voice-call-drawer-btn", call.drawer_open, cx)
                    .icon(lucide_icon(icons::MESSAGE_SQUARE, 15.0))
                    .accessibility_label("Call transcript")
                    .tooltip("Show call transcript")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_voice_call_drawer(cx);
                    })),
            )
            .child(
                pill_button("voice-call-mute-btn", muted, cx)
                    .icon(lucide_icon(
                        if muted { icons::MIC_OFF } else { icons::MIC },
                        15.0,
                    ))
                    .accessibility_label(if muted { "Unmute" } else { "Mute" })
                    .tooltip(if muted {
                        "Unmute microphone"
                    } else {
                        "Mute microphone"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_voice_call_mute(cx);
                    })),
            )
            .child(
                Button::new("voice-call-hangup-btn")
                    .small()
                    .size(px(32.0))
                    .rounded(RADIUS_CHIP)
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(theme::call_hangup_bg())
                            .foreground(theme::call_hangup_fg())
                            .hover(theme::accent_red())
                            .active(theme::accent_red()),
                    )
                    .bg(theme::call_hangup_bg())
                    .text_color(theme::call_hangup_fg())
                    .icon(lucide_icon(icons::PHONE_OFF, 15.0))
                    .accessibility_label("End call")
                    .tooltip(crate::icons::shortcut_tooltip(
                        "End call",
                        "voice.call_toggle",
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.end_voice_call(cx);
                    })),
            )
    }

    fn render_voice_call_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let follows_current =
            self.selection.selected_session.as_ref().is_some_and(|s| {
                self.voice_call.target_session_id.as_deref() == Some(s.id.as_str())
            });
        v_flex()
            .id("voice-call-settings")
            .test_support()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(260.0))
            .p_3()
            .gap_2()
            .rounded(RADIUS_MODAL)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .shadow_lg()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Label::new("Voice speed")
                            .text_sm()
                            .text_color(theme::text_secondary()),
                    )
                    .child(
                        Button::new("voice-call-speed-btn")
                            .small()
                            .rounded(RADIUS_CHIP)
                            .label(self.settings.voice.speed.label())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_voice_call_speed(cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Label::new("Turn pause")
                            .text_sm()
                            .text_color(theme::text_secondary()),
                    )
                    .child(
                        Button::new("voice-call-pace-btn")
                            .small()
                            .rounded(RADIUS_CHIP)
                            .label(self.settings.voice.turn_pace.label())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_voice_call_pace(cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        Label::new("Voice brain")
                            .text_sm()
                            .text_color(theme::text_secondary()),
                    )
                    .child(
                        Button::new("voice-call-model-btn")
                            .small()
                            .rounded(RADIUS_CHIP)
                            .label(self.settings.voice.agent_model.label())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_voice_call_model(cx);
                            })),
                    ),
            )
            .child(
                Button::new("voice-call-follow-btn")
                    .small()
                    .w_full()
                    .rounded(RADIUS_CHIP)
                    .label("Use current session")
                    .disabled(follows_current || self.selection.selected_session.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.follow_current_session_in_call(cx);
                    })),
            )
    }

    fn render_voice_call_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let call = &self.voice_call;
        let show_summary = call.has_user_turns() && !call.summary_posted;
        v_flex()
            .id("voice-call-drawer")
            .test_support()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(380.0))
            .max_h(px(420.0))
            .rounded(RADIUS_MODAL)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .shadow_lg()
            .child(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme::border_subtle())
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                div()
                                    .id("voice-call-drawer-title")
                                    .test_support()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(theme::text_primary())
                                    .child(Label::new(call.target_session_title.clone())),
                            )
                            .child(
                                Label::new(call.phase_text())
                                    .text_xs()
                                    .text_color(theme::text_muted()),
                            ),
                    )
                    .when(show_summary, |el| {
                        el.child(
                            Button::new("voice-call-summary-btn")
                                .small()
                                .rounded(RADIUS_CHIP)
                                .label("Send summary")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.post_voice_call_summary(cx);
                                })),
                        )
                    }),
            )
            .when_some(call.error.clone(), |el, error| {
                el.child(
                    div()
                        .id("voice-call-error")
                        .test_support()
                        .px_4()
                        .pt_2()
                        .text_xs()
                        .text_color(theme::danger_text())
                        .w_full()
                        .min_w_0()
                        .child(error),
                )
            })
            .child(
                v_flex()
                    .id("voice-call-turns")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&call.drawer_scroll)
                    .px_3()
                    .py_3()
                    .gap_2()
                    .when(call.turns.is_empty(), |el| {
                        el.child(
                            div()
                                .id("voice-call-empty")
                                .test_support()
                                .px_1()
                                .text_sm()
                                .text_color(theme::text_muted())
                                .w_full()
                                .min_w_0()
                                .child(EMPTY_DRAWER_HINT),
                        )
                    })
                    .children(
                        call.turns
                            .iter()
                            .enumerate()
                            .map(|(i, turn)| render_call_turn(i, turn)),
                    ),
            )
    }
}

fn pill_button(id: &'static str, active: bool, cx: &App) -> Button {
    let background: Hsla = if active {
        theme::bg_active_row()
    } else {
        theme::control_bg()
    };
    Button::new(id)
        .small()
        .size(px(32.0))
        .rounded(RADIUS_CHIP)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(background)
                .foreground(theme::control_fg())
                .hover(theme::control_hover())
                .active(theme::control_hover()),
        )
        .bg(background)
        .text_color(theme::control_fg())
}

fn render_call_turn(index: usize, turn: &VoiceCallTurn) -> AnyElement {
    let id = gpui_kit::SharedString::from(format!("voice-call-turn-{index}"));
    match turn.role {
        VoiceTurnRole::User => h_flex()
            .id(id)
            .test_support()
            .w_full()
            .justify_end()
            .child(
                div()
                    .max_w(px(280.0))
                    .min_w_0()
                    .overflow_hidden()
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_user_bubble())
                    .text_sm()
                    .text_color(theme::text_primary())
                    .child(turn.text.clone()),
            )
            .into_any_element(),
        VoiceTurnRole::Agent => h_flex()
            .id(id)
            .test_support()
            .w_full()
            .justify_start()
            .child(
                div()
                    .max_w(px(280.0))
                    .min_w_0()
                    .overflow_hidden()
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .text_sm()
                    .text_color(theme::text_primary())
                    .child(turn.text.clone()),
            )
            .into_any_element(),
        VoiceTurnRole::System => h_flex()
            .id(id)
            .test_support()
            .w_full()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px_3()
                    .py_1p5()
                    .rounded(RADIUS_ROW)
                    .bg(theme::chip_bg())
                    .text_xs()
                    .text_color(theme::text_muted())
                    .overflow_hidden()
                    .child(turn.text.clone()),
            )
            .into_any_element(),
    }
}
