//! Secrets caught in the composer: masked chips, and the hand-over to the session's host.
//!
//! Chips live in memory only. They are never part of a draft, the outbox or a sent message. Once
//! the host has stored them, the composer gets a line with the file path instead of the value.

use super::*;
use gpui_kit::Hsla;
use gpui_kit::base::TestTextExt;
use multibot_core::secrets::{
    DetectedSecret, SECRET_COMMAND_USAGE, SecretSlashCommand, detect_pasted_secrets,
    parse_secret_slash_command, staged_secret_prompt_line,
};
use multibot_proto::StagedSecretRef;
use std::time::Duration;
use tokio::sync::oneshot;

/// Longer than the daemon's own 1Password limit, so its clearer error arrives first.
const SECRET_STAGE_TIMEOUT: Duration = Duration::from_secs(30);

type StageOutcome = Result<Vec<StagedSecretRef>, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingSecret {
    pub id: u64,
    pub secret: DetectedSecret,
}

/// The one `StageSecrets` request in flight. Dropping it cancels the hand-over.
#[derive(Debug)]
pub(crate) struct SecretStage {
    request_id: String,
    host: String,
    /// The chat, room or draft the secrets belong to.
    target: String,
    ids: Vec<u64>,
    /// Set when the user pressed send: whether to force, and the composer at that moment.
    send: Option<(bool, InputContent)>,
    done: Option<oneshot::Sender<StageOutcome>>,
    _timeout: gpui_kit::Task<()>,
}

impl ChatViewState {
    pub(crate) fn clear_secrets(&mut self) {
        self.pending_secrets.clear();
        self.secret_stage = None;
    }

    fn hold_secret(&mut self, secret: DetectedSecret) -> u64 {
        self.next_secret_id += 1;
        self.pending_secrets.push(PendingSecret {
            id: self.next_secret_id,
            secret,
        });
        self.next_secret_id
    }

    fn secret_ids(&self) -> Vec<u64> {
        self.pending_secrets.iter().map(|s| s.id).collect()
    }

    /// Takes a chip away. A hand-over that includes it is cancelled.
    fn take_secret(&mut self, id: u64) -> Option<DetectedSecret> {
        self.secret_stage.take_if(|stage| stage.ids.contains(&id));
        let index = self.pending_secrets.iter().position(|s| s.id == id)?;
        Some(self.pending_secrets.remove(index).secret)
    }

    /// Passes the host's answer on. Every window sees it, but only the one that asked has the id.
    pub(crate) fn finish_secret_stage(&mut self, request_id: &str, outcome: StageOutcome) {
        if let Some(stage) = &mut self.secret_stage
            && stage.request_id == request_id
            && let Some(done) = stage.done.take()
        {
            let _ = done.send(outcome);
        }
    }

    pub(crate) fn fail_secret_stage_on_host(&mut self, host: &str, reason: String) {
        if let Some(stage) = &self.secret_stage
            && stage.host == host
        {
            let request_id = stage.request_id.clone();
            self.finish_secret_stage(&request_id, Err(reason));
        }
    }
}

impl MultibotView {
    /// Host and identity of the chat, room or draft the composer writes to.
    fn secret_target(&self) -> Option<(String, String)> {
        if let Some(open) = &self.rooms.open {
            return Some((open.host.clone(), format!("room:{}", open.room_id)));
        }
        let host = self.active_session_host().to_string();
        if let Some(session) = &self.selection.selected_session {
            return Some((host, self.session_key_for(session)));
        }
        self.chat_state
            .draft_session
            .is_some()
            .then(|| (host, "draft".to_string()))
    }

    fn composer_takes_paste(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.inputs
            .prompt_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            && self.active_composer_agent() != AgentKind::Shell
    }

    /// Turns secrets in pasted text into chips and pastes the rest. Returns false when there is
    /// nothing to hold back, so the normal paste runs.
    pub(super) fn hold_pasted_secrets(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer_takes_paste(window, cx) {
            return false;
        }
        // `/secret NAME=` waits for the raw value, and the whole line is held back on send.
        let composer = self.inputs.prompt_input.read(cx).value();
        if parse_secret_slash_command(&composer).is_some()
            || parse_secret_slash_command(text).is_some()
        {
            return false;
        }
        let scan = detect_pasted_secrets(text);
        if scan.secrets.is_empty() {
            return false;
        }
        for secret in scan.secrets {
            self.chat_state.hold_secret(secret);
        }
        self.inputs.prompt_input.update(cx, |input, cx| {
            input.replace(scan.cleaned_text, window, cx);
        });
        cx.notify();
        true
    }

    /// `Ctrl+Shift+V` in the composer: pastes the text as it is.
    pub(super) fn paste_plain_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.composer_takes_paste(window, cx) {
            return false;
        }
        let Some(text) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|text| !text.is_empty())
        else {
            return false;
        };
        self.inputs
            .prompt_input
            .update(cx, |input, cx| input.replace(text, window, cx));
        true
    }

    /// Stops a send that would carry a secret. `/secret` becomes a chip, and waiting chips go to
    /// the host first. Returns true when the send must not go on.
    pub(super) fn hold_send_for_secrets(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = self.inputs.prompt_input.read(cx).value();
        match parse_secret_slash_command(&text) {
            Some(_) if self.active_composer_agent() == AgentKind::Shell => {
                self.notice = Some("/secret works in agent chats, not in a shell.".into());
                cx.notify();
                return true;
            }
            Some(SecretSlashCommand::Stage(secret)) => {
                self.inputs
                    .prompt_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.slash_picker_state.close();
                let id = self.chat_state.hold_secret(secret);
                self.stage_secrets(vec![id], None, window, cx);
                return true;
            }
            Some(SecretSlashCommand::Invalid) => {
                self.notice = Some(SECRET_COMMAND_USAGE.into());
                cx.notify();
                return true;
            }
            None => {}
        }
        if self.chat_state.pending_secrets.is_empty() {
            return false;
        }
        self.stage_secrets(self.chat_state.secret_ids(), Some(force), window, cx);
        true
    }

    /// Sends chips to the host. With `send_force`, the message follows once they are stored.
    fn stage_secrets(
        &mut self,
        ids: Vec<u64>,
        send_force: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let send = send_force.map(|force| (force, self.inputs.prompt_input.read(cx).content()));
        cx.notify();
        if let Some(stage) = &mut self.chat_state.secret_stage {
            if send.is_some() {
                stage.send = send;
            }
            return;
        }
        let Some((host, target)) = self.secret_target() else {
            self.notice = Some("Select a session first.".into());
            return;
        };
        let secrets: Vec<_> = self
            .chat_state
            .pending_secrets
            .iter()
            .filter(|pending| ids.contains(&pending.id))
            .map(|pending| pending.secret.to_input())
            .collect();
        if secrets.is_empty() {
            return;
        }
        self.chat_state.next_secret_id += 1;
        let request_id = format!(
            "secrets-{}-{}",
            self.sync.view_id, self.chat_state.next_secret_id
        );
        let request = ClientRequest::StageSecrets {
            request_id: request_id.clone(),
            secrets,
        };
        let sent = self
            .tx_for_host(&host)
            .is_some_and(|tx| tx.send(request).is_ok());
        if !sent {
            self.notice = Some("Could not secure the secret: not connected to its server.".into());
            return;
        }

        let (done, outcome) = oneshot::channel::<StageOutcome>();
        let timer = cx.background_executor().timer(SECRET_STAGE_TIMEOUT);
        let timed_out_id = request_id.clone();
        let timeout = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, _| {
                let reason = "The server did not answer in time. The secret was not sent.";
                this.chat_state
                    .finish_secret_stage(&timed_out_id, Err(reason.into()));
            });
        });
        let answered_id = request_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            // The sender is dropped when the hand-over is cancelled.
            let Ok(outcome) = outcome.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.on_secret_stage_finished(&answered_id, outcome, window, cx);
            });
        })
        .detach();
        self.chat_state.secret_stage = Some(SecretStage {
            request_id,
            host,
            target,
            ids,
            send,
            done: Some(done),
            _timeout: timeout,
        });
    }

    fn on_secret_stage_finished(
        &mut self,
        request_id: &str,
        outcome: StageOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(stage) = self
            .chat_state
            .secret_stage
            .take_if(|stage| stage.request_id == request_id)
        else {
            return;
        };
        cx.notify();
        let references = match outcome {
            Ok(references) if references.len() == stage.ids.len() => references,
            Ok(_) => {
                self.notice = Some("The server did not store every secret. Try again.".into());
                return;
            }
            Err(reason) => {
                self.notice = Some(reason);
                return;
            }
        };
        if self.secret_target() != Some((stage.host, stage.target)) {
            self.notice = Some("The chat changed before the secret was stored. Try again.".into());
            return;
        }
        self.chat_state
            .pending_secrets
            .retain(|pending| !stage.ids.contains(&pending.id));

        self.apply_pending_draft(window, cx);
        let lines: Vec<_> = references.iter().map(staged_secret_prompt_line).collect();
        let content = self.inputs.prompt_input.read(cx).content();
        let unchanged = stage
            .send
            .as_ref()
            .is_some_and(|(_, sent)| *sent == content);
        self.inputs.prompt_input.update(cx, |input, cx| {
            let value = input.value();
            let gap = if value.trim().is_empty() { "" } else { "\n\n" };
            input.set_selected_range(value.len()..value.len(), cx);
            input.replace(format!("{gap}{}\n", lines.join("\n")), window, cx);
        });
        match stage.send {
            Some((force, _)) if unchanged => {
                self.send_current_prompt_with_force(force, window, cx);
            }
            Some(_) => {
                self.notice =
                    Some("The secret is stored. Press Enter to send your message.".into());
            }
            None => {}
        }
    }

    fn keep_secret_raw(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(secret) = self.chat_state.take_secret(id) {
            self.inputs.prompt_input.update(cx, |input, cx| {
                input.replace(secret.raw_text(), window, cx);
            });
            cx.notify();
        }
    }

    /// The masked chips above the composer.
    pub(super) fn render_pending_secrets(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut strip = h_flex()
            .id("pending-secrets-bar")
            .test_support()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .px_3()
            .py(px(10.0))
            .border_b_1()
            .border_color(theme::border_subtle());
        for pending in &self.chat_state.pending_secrets {
            let id = pending.id;
            let securing = self
                .chat_state
                .secret_stage
                .as_ref()
                .is_some_and(|stage| stage.ids.contains(&id));
            let label = pending.secret.masked_label();
            let mut chip = h_flex()
                .id(SharedString::from(format!("pending-secret-{id}")))
                .test_support()
                .h(px(28.0))
                .items_center()
                .gap_2()
                .pl_2p5()
                .pr_2()
                .rounded(RADIUS_CHIP)
                .bg(theme::bg_canvas())
                .border_1()
                .border_color(theme::border_subtle())
                .text_xs()
                .child(
                    div()
                        .text_color(theme::text_primary())
                        .child(label.clone())
                        .test_text(label),
                );
            if securing {
                chip = chip.child(div().text_color(theme::text_muted()).child("Securing…"));
            } else {
                chip = chip
                    .child(secret_action(
                        format!("secure-secret-{id}"),
                        "Secure",
                        theme::accent_blue(),
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.stage_secrets(vec![id], None, window, cx);
                        }),
                    ))
                    .child(secret_action(
                        format!("keep-raw-secret-{id}"),
                        "Keep raw",
                        theme::accent_amber(),
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.keep_secret_raw(id, window, cx);
                        }),
                    ));
            }
            strip = strip.child(
                chip.child(
                    div()
                        .id(SharedString::from(format!("dismiss-secret-{id}")))
                        .role(Role::Button)
                        .aria_label("Remove secret")
                        .test_support()
                        .cursor_pointer()
                        .text_color(theme::text_muted())
                        .hover(|s| s.text_color(theme::text_primary()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.chat_state.take_secret(id);
                                cx.notify();
                            }),
                        )
                        .child(lucide_icon(icons::X, 12.0)),
                ),
            );
        }
        if self.chat_state.pending_secrets.len() > 1 && self.chat_state.secret_stage.is_none() {
            strip = strip.child(div().text_xs().child(secret_action(
                "secure-all-secrets".into(),
                "Secure all",
                theme::accent_blue(),
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.stage_secrets(this.chat_state.secret_ids(), None, window, cx);
                }),
            )));
        }
        strip.into_any_element()
    }
}

fn secret_action(
    id: String,
    label: &'static str,
    color: Hsla,
    on_press: impl Fn(&MouseDownEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    div()
        .id(SharedString::from(id))
        .role(Role::Button)
        .aria_label(label)
        .test_support()
        .cursor_pointer()
        .text_color(color)
        .hover(|s| s.text_color(theme::text_primary()))
        .on_mouse_down(MouseButton::Left, on_press)
        .child(label)
}
