use super::*;
use multibot_proto::{HandoverContext, HarnessChoice, ServerEvent};

const AGENTS: [AgentKind; 4] = [
    AgentKind::Antigravity,
    AgentKind::Pi,
    AgentKind::Claude,
    AgentKind::Codex,
];

fn ui_switch(cx: &mut TestAppContext, from: AgentKind, to: AgentKind, preserve_options: bool) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let previous = SessionSummary {
            id: "old".into(),
            agent: from,
            title: "Keep title".into(),
            cwd: Some("/repo".into()),
            workspace: Some("Build".into()),
            model: Some("m1".into()),
            ..Default::default()
        };
        let target = HarnessChoice {
            agent: to,
            model: Some("m2".into()),
            label: "Target".into(),
        };
        let history = vec![ChatMessage {
            id: "memory".into(),
            role: MessageRole::Assistant,
            text: "MEMORY_42".into(),
            ..Default::default()
        }];
        let options = SessionOptions {
            model: Some("m1".into()),
            effort: Some(EffortLevel::High),
            permission: Some(PermissionLevel::Ask),
        };
        let workspace = view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![previous.clone()];
            v.selection.selected_session = Some(previous.clone());
            v.history.messages = history.clone();
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Build", None)
                .unwrap();
            let key = v.session_key_for(&previous);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &ws.id);
            v.sidebar_state
                .workspace_store
                .favorites
                .insert(key.clone());
            if preserve_options {
                v.chat_state.composer_options.insert(key, options.clone());
            }
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("Keep draft", window, cx));
            v.chat_state.pending_attachments.push(StagedAttachment {
                path: PathBuf::from("/tmp/parity-note.txt"),
                is_image: false,
                size_bytes: 4,
                inserted_token: "parity-note.txt".into(),
            });
            v.set_reply_quote("memory".into(), "Keep quote".into(), cx);
            v.request_harness_switch(target.clone(), cx);
            ws.id
        });
        let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let (sent, chosen, context) = requests
            .iter()
            .find_map(|r| match r {
                ClientRequest::SwitchHarness {
                    session,
                    target,
                    context,
                } => Some((session, target, context)),
                _ => None,
            })
            .expect("SwitchHarness must be sent");
        assert_eq!(sent.title, previous.title);
        assert_eq!(chosen, &target);
        assert_eq!(context, &HandoverContext::from_messages(&history));
        let next = SessionSummary {
            id: "new".into(),
            agent: to,
            model: target.model,
            ..previous.clone()
        };
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::HarnessSwitched {
                    previous: previous.clone(),
                    session: next.clone(),
                },
                cx,
            )
        });
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.selection.selected_session.as_ref(), Some(&next));
        assert_eq!(v.history.messages, history);
        assert_eq!(
            v.inputs.prompt_input.read(cx).value().as_ref(),
            "Keep draft"
        );
        assert_eq!(v.chat_state.pending_attachments.len(), 1);
        assert_eq!(
            v.chat_state.pending_attachments[0].path,
            PathBuf::from("/tmp/parity-note.txt")
        );
        assert!(v.chat_state.reply_quote.is_some());
        let key = v.session_key_for(&next);
        assert_eq!(
            v.sidebar_state.workspace_store.effective_workspace_id(&key),
            workspace
        );
        assert!(v.sidebar_state.workspace_store.favorites.contains(&key));
        if preserve_options {
            let actual = v.active_composer_options();
            assert_eq!(
                actual.effort, options.effort,
                "effort lost on {from:?} -> {to:?}"
            );
            assert_eq!(
                actual.permission, options.permission,
                "permissions lost on {from:?} -> {to:?}"
            );
        }
    })
    .unwrap();
}

macro_rules! switch_test {
    ($name:ident, $from:ident, $to:ident) => {
        #[gpui_kit::test]
        fn $name(cx: &mut TestAppContext) {
            ui_switch(cx, AgentKind::$from, AgentKind::$to, false);
        }
    };
}
switch_test!(
    parity_ui_switch_antigravity_antigravity,
    Antigravity,
    Antigravity
);
switch_test!(parity_ui_switch_antigravity_pi, Antigravity, Pi);
switch_test!(parity_ui_switch_antigravity_claude, Antigravity, Claude);
switch_test!(parity_ui_switch_antigravity_codex, Antigravity, Codex);
switch_test!(parity_ui_switch_pi_antigravity, Pi, Antigravity);
switch_test!(parity_ui_switch_pi_pi, Pi, Pi);
switch_test!(parity_ui_switch_pi_claude, Pi, Claude);
switch_test!(parity_ui_switch_pi_codex, Pi, Codex);
switch_test!(parity_ui_switch_claude_antigravity, Claude, Antigravity);
switch_test!(parity_ui_switch_claude_pi, Claude, Pi);
switch_test!(parity_ui_switch_claude_claude, Claude, Claude);
switch_test!(parity_ui_switch_claude_codex, Claude, Codex);
switch_test!(parity_ui_switch_codex_antigravity, Codex, Antigravity);
switch_test!(parity_ui_switch_codex_pi, Codex, Pi);
switch_test!(parity_ui_switch_codex_claude, Codex, Claude);
switch_test!(parity_ui_switch_codex_codex, Codex, Codex);

enum OptionsAxis {
    Model,
    Effort,
    Permission,
    MaxEffort,
}

fn ui_options(cx: &mut TestAppContext, agent: AgentKind, axis: OptionsAxis) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "options".into(),
                agent,
                ..Default::default()
            });
            v.chat_state.composer_menu_open = true;
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("Keep draft", window, cx));
            v.history.messages = vec![ChatMessage {
                text: "Keep history".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        match axis {
            OptionsAxis::Model => {
                assert_ne!(
                    window.find("composer-model-0").disabled(),
                    Some(true),
                    "{agent:?} model picker must work"
                );
                window.click("composer-model-1", cx);
                window.render_frame(cx);
                assert_eq!(window.find("composer-model-1").checked(), Some(true));
            }
            OptionsAxis::Effort => {
                for index in 0..3 {
                    assert_ne!(
                        window.find(format!("composer-effort-{index}")).disabled(),
                        Some(true),
                        "{agent:?} effort picker must work"
                    );
                    window.click(format!("composer-effort-{index}"), cx);
                    window.render_frame(cx);
                    assert_eq!(
                        window.find(format!("composer-effort-{index}")).checked(),
                        Some(true)
                    );
                }
                if matches!(agent, AgentKind::Antigravity | AgentKind::Codex) {
                    window.click("composer-effort-3", cx);
                    window.render_frame(cx);
                    assert_eq!(
                        view.read(cx).active_composer_options().effort,
                        Some(EffortLevel::Max)
                    );
                }
            }
            OptionsAxis::MaxEffort => {
                assert!(
                    window.try_find("composer-effort-3").is_some(),
                    "{agent:?}: Max effort must be available in the composer"
                );
                assert_ne!(window.find("composer-effort-3").disabled(), Some(true));
                window.click("composer-effort-3", cx);
                window.render_frame(cx);
                assert_eq!(window.find("composer-effort-3").checked(), Some(true));
                assert_eq!(
                    view.read(cx).active_composer_options().effort,
                    Some(EffortLevel::Max)
                );
            }
            OptionsAxis::Permission => {
                for index in [1, 2, 0] {
                    assert_ne!(
                        window
                            .find(format!("composer-permission-{index}"))
                            .disabled(),
                        Some(true),
                        "{agent:?} permission picker must work"
                    );
                    window.click(format!("composer-permission-{index}"), cx);
                    window.render_frame(cx);
                    assert_eq!(
                        window
                            .find(format!("composer-permission-{index}"))
                            .checked(),
                        Some(true)
                    );
                }
            }
        }
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Keep draft"
        );
        assert_eq!(view.read(cx).history.messages[0].text, "Keep history");
    })
    .unwrap();
}

macro_rules! ui_option_test {
    ($(#[$attribute:meta])* $name:ident, $agent:ident, $axis:ident) => {
        #[gpui_kit::test] $(#[$attribute])*
        fn $name(cx: &mut TestAppContext) { ui_options(cx, AgentKind::$agent, OptionsAxis::$axis); }
    };
}
ui_option_test!(parity_antigravity_ui_models, Antigravity, Model);
ui_option_test!(parity_antigravity_ui_effort, Antigravity, Effort);
ui_option_test!(parity_antigravity_ui_permissions, Antigravity, Permission);
ui_option_test!(
    #[ignore = "BUG: pi-composer-options-disabled"]
    parity_pi_ui_models,
    Pi,
    Model
);
ui_option_test!(
    #[ignore = "BUG: pi-composer-options-disabled"]
    parity_pi_ui_effort,
    Pi,
    Effort
);
ui_option_test!(
    #[ignore = "BUG: pi-composer-options-disabled"]
    parity_pi_ui_permissions,
    Pi,
    Permission
);
ui_option_test!(parity_claude_ui_models, Claude, Model);
ui_option_test!(parity_claude_ui_effort, Claude, Effort);
ui_option_test!(parity_claude_ui_permissions, Claude, Permission);
ui_option_test!(parity_codex_ui_models, Codex, Model);
ui_option_test!(parity_codex_ui_effort, Codex, Effort);
ui_option_test!(parity_codex_ui_permissions, Codex, Permission);

fn rich_input(cx: &mut TestAppContext, agent: AgentKind) {
    let (handle, view) = open_test_chat_window(cx);
    let dir = std::env::temp_dir().join(format!(
        "multibot-parity-rich-{}-{agent:?}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let note = dir.join("probe-note.txt");
    let image = dir.join("probe.png");
    std::fs::write(&note, "SECRET_WORD_42").unwrap();
    std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(SessionSummary {
                id: "rich".into(),
                agent,
                ..Default::default()
            });
            v.stage_dropped_paths(&[note.clone(), image.clone()], window, cx);
            assert_eq!(v.chat_state.pending_attachments.len(), 2);
            v.set_reply_quote("old".into(), "Quoted sentence".into(), cx);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Read attachments", window, cx)
            });
            v.send_current_prompt(window, cx);
        });
        let text = std::iter::from_fn(|| rx.try_recv().ok())
            .find_map(|r| match r {
                ClientRequest::SendPrompt { text, .. } => Some(text),
                _ => None,
            })
            .expect("rich input SendPrompt");
        assert!(
            text.contains(note.to_str().unwrap()),
            "file path substitution: {text}"
        );
        assert!(
            text.contains(image.to_str().unwrap()),
            "image path substitution: {text}"
        );
        assert!(text.contains("Quoted sentence"), "reply quote: {text}");
        assert!(view.read(cx).chat_state.pending_attachments.is_empty());
    })
    .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
#[gpui_kit::test]
fn parity_antigravity_rich_input(cx: &mut TestAppContext) {
    rich_input(cx, AGENTS[0]);
}
#[gpui_kit::test]
fn parity_pi_rich_input(cx: &mut TestAppContext) {
    rich_input(cx, AGENTS[1]);
}
#[gpui_kit::test]
fn parity_claude_rich_input(cx: &mut TestAppContext) {
    rich_input(cx, AGENTS[2]);
}
#[gpui_kit::test]
fn parity_codex_rich_input(cx: &mut TestAppContext) {
    rich_input(cx, AGENTS[3]);
}

macro_rules! switch_options_test {
    ($name:ident, $from:ident, $to:ident) => {
        #[gpui_kit::test]
        #[ignore = "BUG: switch-drops-composer-effort-and-permission"]
        fn $name(cx: &mut TestAppContext) {
            ui_switch(cx, AgentKind::$from, AgentKind::$to, true);
        }
    };
}
switch_options_test!(
    parity_ui_switch_antigravity_antigravity_options,
    Antigravity,
    Antigravity
);
switch_options_test!(parity_ui_switch_antigravity_pi_options, Antigravity, Pi);
switch_options_test!(
    parity_ui_switch_antigravity_claude_options,
    Antigravity,
    Claude
);
switch_options_test!(
    parity_ui_switch_antigravity_codex_options,
    Antigravity,
    Codex
);
switch_options_test!(parity_ui_switch_pi_antigravity_options, Pi, Antigravity);
switch_options_test!(parity_ui_switch_pi_pi_options, Pi, Pi);
switch_options_test!(parity_ui_switch_pi_claude_options, Pi, Claude);
switch_options_test!(parity_ui_switch_pi_codex_options, Pi, Codex);
switch_options_test!(
    parity_ui_switch_claude_antigravity_options,
    Claude,
    Antigravity
);
switch_options_test!(parity_ui_switch_claude_pi_options, Claude, Pi);
switch_options_test!(parity_ui_switch_claude_claude_options, Claude, Claude);
switch_options_test!(parity_ui_switch_claude_codex_options, Claude, Codex);
switch_options_test!(
    parity_ui_switch_codex_antigravity_options,
    Codex,
    Antigravity
);
switch_options_test!(parity_ui_switch_codex_pi_options, Codex, Pi);
switch_options_test!(parity_ui_switch_codex_claude_options, Codex, Claude);
switch_options_test!(parity_ui_switch_codex_codex_options, Codex, Codex);

ui_option_test!(
    #[ignore = "BUG: claude-max-effort-not-in-composer"]
    parity_claude_ui_max_effort,
    Claude,
    MaxEffort
);
ui_option_test!(
    #[ignore = "BUG: pi-max-effort-not-in-composer"]
    parity_pi_ui_max_effort,
    Pi,
    MaxEffort
);
