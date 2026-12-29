use super::*;
use gpui_kit::{AnyWindowHandle, Entity};
use multibot_proto::{ServerEvent, StagedSecretRef};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const BODY: &str = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6";

/// Built from parts, so no secret scanner takes a fixture for a real key.
fn github_key() -> String {
    ["gh", "p_", BODY].concat()
}

fn env_line(name: &str) -> String {
    [name, BODY].join("=")
}

struct Chat {
    handle: AnyWindowHandle,
    view: Entity<MultibotView>,
    rx: UnboundedReceiver<ClientRequest>,
}

impl Chat {
    /// A focused, empty composer in an open Claude chat.
    fn open(cx: &mut TestAppContext) -> Self {
        let (handle, view) = open_test_chat_window(cx);
        let (tx, rx) = unbounded_channel();
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.connection.daemon_tx = Some(tx);
                v.selection.selected_session = Some(SessionSummary {
                    id: "secret-chat".into(),
                    agent: AgentKind::Claude,
                    ..Default::default()
                });
                v.inputs
                    .prompt_input
                    .update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        Self { handle, view, rx }
    }

    fn paste(&self, cx: &mut TestAppContext, chord: &str, text: &str) {
        cx.update_window(self.handle, |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
            window.press(chord, cx);
            window.render_frame(cx);
        })
        .unwrap();
    }

    fn click(&self, cx: &mut TestAppContext, id: String) {
        cx.update_window(self.handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(SharedString::from(id), cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    /// Presses send, after replacing the composer's text when `text` is given.
    fn send(&self, cx: &mut TestAppContext, text: Option<&str>) {
        cx.update_window(self.handle, |_, window, cx| {
            self.view.update(cx, |v, cx| {
                if let Some(text) = text {
                    v.inputs.prompt_input.update(cx, |input, cx| {
                        input.set_value(text.to_string(), window, cx)
                    });
                }
                v.send_current_prompt(window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn answer(&self, cx: &mut TestAppContext, event: ServerEvent) {
        cx.update_window(self.handle, |_, _, cx| {
            self.view.update(cx, |v, cx| {
                let host = v.active_session_host().to_string();
                v.handle_daemon_server_event_with_hint(&host, event, false, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn composer(&self, cx: &mut TestAppContext) -> String {
        self.view.read_with(cx, |v, cx| {
            v.inputs.prompt_input.read(cx).value().to_string()
        })
    }

    fn labels(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.view.read_with(cx, |v, _| {
            let chips = &v.chat_state.pending_secrets;
            chips.iter().map(|p| p.secret.masked_label()).collect()
        })
    }

    fn chip_id(&self, cx: &mut TestAppContext, index: usize) -> u64 {
        self.view
            .read_with(cx, |v, _| v.chat_state.pending_secrets[index].id)
    }

    fn notice(&self, cx: &mut TestAppContext) -> String {
        self.view
            .read_with(cx, |v, _| v.notice.clone())
            .unwrap_or_default()
    }

    /// Everything sent since the last call. Only `StageSecrets` may carry the raw value.
    fn requests(&mut self) -> Vec<ClientRequest> {
        let requests: Vec<_> = std::iter::from_fn(|| self.rx.try_recv().ok()).collect();
        for request in &requests {
            if !matches!(request, ClientRequest::StageSecrets { .. }) {
                let wire = serde_json::to_string(request).unwrap();
                assert!(!wire.contains(BODY), "a raw secret left the composer");
            }
        }
        requests
    }

    /// The one `StageSecrets` request sent: its id, and the names with their values.
    fn staged(&mut self) -> (String, Vec<(String, Option<String>)>) {
        let mut found: Vec<_> = self
            .requests()
            .into_iter()
            .filter_map(|request| match request {
                ClientRequest::StageSecrets {
                    request_id,
                    secrets,
                } => Some((
                    request_id,
                    secrets.into_iter().map(|s| (s.name, s.value)).collect(),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(found.len(), 1, "expected one StageSecrets request");
        found.remove(0)
    }

    fn prompts(&mut self) -> Vec<String> {
        self.requests()
            .into_iter()
            .filter_map(|request| match request {
                ClientRequest::SendPrompt { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }
}

fn stored(request_id: &str, names: &[&str]) -> ServerEvent {
    ServerEvent::SecretsStaged {
        request_id: request_id.into(),
        references: names
            .iter()
            .map(|name| StagedSecretRef {
                name: (*name).into(),
                path: format!("/home/me/.multibot/secrets/{name}-1"),
                expires_at_ms: 1,
            })
            .collect(),
    }
}

#[gpui_kit::test]
fn a_pasted_key_becomes_a_masked_chip_and_the_rest_is_pasted(cx: &mut TestAppContext) {
    let chat = Chat::open(cx);
    let text = format!("Use {} for the deploy", github_key());
    chat.paste(cx, "ctrl-v", &text);

    assert_eq!(chat.composer(cx), "Use GITHUB_TOKEN for the deploy");
    assert_eq!(chat.labels(cx), ["GITHUB_TOKEN ••••o5P6"]);
    cx.update_window(chat.handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("pending-secrets-bar").visible());
        assert!(window.try_find("secure-all-secrets").is_none());
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == "GITHUB_TOKEN ••••o5P6"));
        assert!(!texts.iter().any(|t| t.text().contains(BODY)));
    })
    .unwrap();
}

#[gpui_kit::test]
fn ordinary_text_and_the_bypass_chord_paste_unchanged(cx: &mut TestAppContext) {
    let chat = Chat::open(cx);
    chat.paste(cx, "ctrl-v", "PORT=3000 ");
    chat.paste(cx, "ctrl-shift-v", &github_key());

    assert_eq!(chat.composer(cx), format!("PORT=3000 {}", github_key()));
    assert!(chat.labels(cx).is_empty());
}

#[gpui_kit::test]
fn keep_raw_puts_the_text_back_and_remove_does_not(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    let line = env_line("DB_PASSWORD");
    chat.paste(cx, "ctrl-v", &format!("{line}\n{}", github_key()));
    assert_eq!(chat.labels(cx).len(), 2);
    assert!(!chat.composer(cx).contains(BODY));

    let github = chat.chip_id(cx, 1);
    chat.click(cx, format!("dismiss-secret-{github}"));
    let database = chat.chip_id(cx, 0);
    chat.click(cx, format!("keep-raw-secret-{database}"));

    assert!(chat.composer(cx).contains(&line));
    assert!(!chat.composer(cx).contains(&github_key()));
    assert!(chat.labels(cx).is_empty());
    assert!(
        !chat
            .requests()
            .iter()
            .any(|r| matches!(r, ClientRequest::StageSecrets { .. }))
    );
}

#[gpui_kit::test]
fn secure_all_stores_every_chip_and_writes_only_references(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    let block = format!("{}\n{}", env_line("DB_PASSWORD"), github_key());
    chat.paste(cx, "ctrl-v", &block);
    chat.click(cx, "secure-all-secrets".into());

    let (request_id, secrets) = chat.staged();
    assert_eq!(
        secrets,
        [
            ("DB_PASSWORD".to_string(), Some(BODY.to_string())),
            ("GITHUB_TOKEN".to_string(), Some(github_key())),
        ]
    );
    let names = ["DB_PASSWORD", "GITHUB_TOKEN"];
    // An answer meant for another window changes nothing here.
    chat.answer(cx, stored("secrets-other-1", &names));
    assert_eq!(chat.labels(cx).len(), 2);

    chat.answer(cx, stored(&request_id, &names));
    assert!(chat.labels(cx).is_empty());
    let composer = chat.composer(cx);
    assert!(composer.contains("/home/me/.multibot/secrets/DB_PASSWORD-1"));
    assert!(composer.contains("/home/me/.multibot/secrets/GITHUB_TOKEN-1"));
    assert!(!composer.contains(BODY));
    assert!(chat.prompts().is_empty(), "Secure all must not send");
}

#[gpui_kit::test]
fn send_stores_the_chips_first_and_then_sends_the_message(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    chat.paste(cx, "ctrl-v", &format!("Deploy with {}", github_key()));
    chat.send(cx, None);

    let (request_id, _) = chat.staged();
    assert_eq!(chat.composer(cx), "Deploy with GITHUB_TOKEN");
    chat.answer(cx, stored(&request_id, &["GITHUB_TOKEN"]));

    let prompts = chat.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].starts_with("Deploy with GITHUB_TOKEN"));
    assert!(prompts[0].contains("/home/me/.multibot/secrets/GITHUB_TOKEN-1"));
    assert_eq!(chat.composer(cx), "");
}

#[gpui_kit::test]
fn an_edit_while_securing_keeps_the_message_in_the_composer(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    chat.paste(cx, "ctrl-v", &format!("Deploy with {}", github_key()));
    chat.send(cx, None);
    let (request_id, _) = chat.staged();
    cx.update_window(chat.handle, |_, window, cx| window.input(" but wait", cx))
        .unwrap();
    chat.answer(cx, stored(&request_id, &["GITHUB_TOKEN"]));

    assert!(chat.prompts().is_empty());
    let composer = chat.composer(cx);
    assert!(composer.starts_with("Deploy with GITHUB_TOKEN but wait"));
    assert!(chat.notice(cx).contains("Press Enter"));
}

#[gpui_kit::test]
fn a_failed_hand_over_keeps_the_chip_and_sends_nothing(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    chat.paste(cx, "ctrl-v", &github_key());
    chat.send(cx, None);
    let (request_id, _) = chat.staged();
    chat.answer(
        cx,
        ServerEvent::Error {
            code: "stage_secrets_failed".into(),
            message: format!("{request_id}: disk is full"),
        },
    );
    assert_eq!(chat.notice(cx), "disk is full");
    assert_eq!(chat.labels(cx).len(), 1);

    // A server from before this feature does not echo the request id.
    chat.send(cx, None);
    chat.staged();
    chat.answer(
        cx,
        ServerEvent::Error {
            code: "bad_request".into(),
            message: "unknown variant `stage_secrets`, expected `ping`".into(),
        },
    );
    assert!(chat.notice(cx).contains("Safe secrets needs a newer"));
    assert_eq!(chat.labels(cx).len(), 1);
    assert!(chat.prompts().is_empty());
}

#[gpui_kit::test]
fn switching_chats_clears_chips_and_cancels_the_hand_over(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    chat.paste(cx, "ctrl-v", &github_key());
    chat.send(cx, None);
    let (request_id, _) = chat.staged();
    cx.update_window(chat.handle, |_, window, cx| {
        chat.view.update(cx, |v, cx| {
            let other = SessionSummary {
                id: "other-chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.select_session(other, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    assert!(chat.labels(cx).is_empty());

    chat.answer(cx, stored(&request_id, &["GITHUB_TOKEN"]));
    assert_eq!(chat.composer(cx), "");
    assert!(chat.prompts().is_empty());
}

#[gpui_kit::test]
fn the_secret_command_never_reaches_the_agent(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    let command = format!("/secret {}", env_line("DB_PASSWORD"));
    chat.send(cx, Some(&command));
    let (request_id, secrets) = chat.staged();
    assert_eq!(
        secrets,
        [("DB_PASSWORD".to_string(), Some(BODY.to_string()))]
    );
    assert_eq!(chat.composer(cx), "");

    chat.answer(cx, stored(&request_id, &["DB_PASSWORD"]));
    let composer = chat.composer(cx);
    assert!(composer.contains(".multibot/secrets/DB_PASSWORD-1"));
    assert!(chat.prompts().is_empty());

    // Without a name there is nothing to store, and it still must not be sent.
    chat.send(cx, Some(&format!("/secret {BODY} extra")));
    assert!(chat.notice(cx).contains("/secret NAME=value"));
    assert!(chat.requests().is_empty());
}

#[gpui_kit::test]
fn a_1password_reference_is_sent_as_a_reference(cx: &mut TestAppContext) {
    let mut chat = Chat::open(cx);
    chat.send(cx, Some("/secret STRIPE_KEY op://prod/stripe/key"));
    assert_eq!(chat.labels(cx), ["STRIPE_KEY (1Password)"]);
    let sent = chat
        .requests()
        .into_iter()
        .find_map(|request| match request {
            ClientRequest::StageSecrets { mut secrets, .. } => secrets.pop(),
            _ => None,
        })
        .expect("StageSecrets");
    assert_eq!(sent.value, None);
    assert_eq!(sent.op_ref.as_deref(), Some("op://prod/stripe/key"));
}
