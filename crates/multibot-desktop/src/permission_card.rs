use super::*;
use gpui_kit::AppContext;
use gpui_kit::base::TestTextExt;
use gpui_kit::component::input::{Input, InputState};

impl MultibotView {
    pub(super) fn active_permission_prompt(&self) -> Option<&PermissionPrompt> {
        let session = self.selection.selected_session.as_ref()?;
        let key = canonical_session_key(self.active_session_host(), session.agent, &session.id);
        self.chat_state.pending_permissions.get(&key)?.first()
    }

    fn active_deny_note(&self) -> Option<&gpui_kit::Entity<InputState>> {
        let prompt = self.active_permission_prompt()?;
        let key =
            canonical_session_key(self.active_session_host(), prompt.agent, &prompt.session_id);
        self.chat_state
            .deny_note_inputs
            .get(&(key, prompt.request_id.clone()))
    }

    /// Whether the user is typing in the deny note of the permission card on screen.
    pub(crate) fn deny_note_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.active_deny_note()
            .is_some_and(|note| note.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(super) fn respond_to_permission(
        &mut self,
        prompt: &PermissionPrompt,
        decision: PermissionDecision,
        cx: &mut Context<Self>,
    ) {
        let host = self.active_session_host().to_string();
        let key = canonical_session_key(&host, prompt.agent, &prompt.session_id);
        // A click rendered before a session switch must never approve another chat.
        if self
            .active_permission_prompt()
            .is_none_or(|p| p.request_id != prompt.request_id || p.session_id != prompt.session_id)
            || !cx
                .global::<SharedAppStore>()
                .pending_permissions
                .get(&key)
                .is_some_and(|pending| pending.iter().any(|p| p.request_id == prompt.request_id))
        {
            return;
        }
        let tx = self.connection.host_txs.get(&host).or_else(|| {
            (self.connection.connected_host.as_deref() == Some(host.as_str()))
                .then_some(self.connection.daemon_tx.as_ref())
                .flatten()
        });
        if tx.is_none_or(|tx| {
            tx.send(ClientRequest::RespondPermission {
                session_id: prompt.session_id.clone(),
                request_id: prompt.request_id.clone(),
                decision,
            })
            .is_err()
        }) {
            self.notice = Some("Not connected. Approval was not sent.".into());
        }
        cx.notify();
    }

    pub(super) fn deny_active_permission(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(prompt) = self.active_permission_prompt().cloned() else {
            return false;
        };
        let message = self
            .active_deny_note()
            .map(|input| input.read(cx).value().trim().to_string())
            .filter(|note| !note.is_empty());
        self.respond_to_permission(&prompt, PermissionDecision::Deny { message }, cx);
        true
    }

    pub(super) fn render_permission_card(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.active_permission_prompt()?.clone();
        let key =
            canonical_session_key(self.active_session_host(), prompt.agent, &prompt.session_id);
        let note = self
            .chat_state
            .deny_note_inputs
            .entry((key, prompt.request_id.clone()))
            .or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("Deny note (optional)"))
            })
            .clone();
        let once = prompt.clone();
        let session = prompt.clone();
        Some(
            div()
                .w_full()
                .max_w(px(960.0))
                .mx_auto()
                .px_5()
                .pb_2()
                .child(
                    v_flex()
                        .id("permission-card")
                        .test_support()
                        .w_full()
                        .gap_2()
                        .p_3()
                        .rounded(crate::theme::RADIUS_MODAL)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(RADIUS_CHIP)
                                        .bg(rgba(0xFBBF2418))
                                        .text_xs()
                                        .text_color(theme::accent_amber())
                                        .child(prompt.tool_name.clone()),
                                )
                                .child(
                                    Label::new("Approval needed")
                                        .text_sm()
                                        .text_color(theme::text_primary()),
                                )
                                .when_some(prompt.reason.clone(), |el, reason| {
                                    el.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme::text_muted())
                                            .child(reason),
                                    )
                                }),
                        )
                        .child(
                            v_flex()
                                .id("permission-preview")
                                .max_h(px(144.0))
                                .overflow_y_scroll()
                                .gap_1()
                                .font_family("monospace")
                                .text_sm()
                                .text_color(theme::text_primary())
                                .child(
                                    div()
                                        .child(prompt.summary.clone())
                                        .test_text(prompt.summary.clone()),
                                )
                                .when_some(prompt.detail.clone(), |el, detail| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_muted())
                                            .child(detail),
                                    )
                                }),
                        )
                        .child(Input::new(&note).id("permission-deny-note"))
                        .child(
                            h_flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Button::new("permission-allow-once")
                                        .label("Allow once")
                                        .primary()
                                        .small()
                                        .rounded(RADIUS_CHIP)
                                        .tooltip("Allow once (Alt+Y)")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.respond_to_permission(
                                                &once,
                                                PermissionDecision::AllowOnce,
                                                cx,
                                            )
                                        })),
                                )
                                .when(prompt.can_allow_for_session, |el| {
                                    el.child(
                                        Button::new("permission-allow-session")
                                            .label("Allow for session")
                                            .small()
                                            .rounded(RADIUS_CHIP)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.respond_to_permission(
                                                    &session,
                                                    PermissionDecision::AllowForSession,
                                                    cx,
                                                )
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("permission-deny")
                                        .label("Deny")
                                        .ghost()
                                        .small()
                                        .rounded(RADIUS_CHIP)
                                        .text_color(theme::danger_text())
                                        .tooltip("Deny (Esc)")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.deny_active_permission(cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
