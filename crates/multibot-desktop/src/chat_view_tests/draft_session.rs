use super::*;

fn seed_draft_sessions(v: &mut MultibotView, agent: AgentKind) {
    v.connection.sessions = vec![
        SessionSummary {
            id: "draft-a".into(),
            agent,
            title: "First".into(),
            cwd: Some("/projects/a".into()),
            updated_at_ms: 10,
            ..Default::default()
        },
        SessionSummary {
            id: "draft-b".into(),
            agent: AgentKind::Claude,
            title: "Second".into(),
            cwd: Some("/projects/b".into()),
            updated_at_ms: 20,
            ..Default::default()
        },
    ];
    v.selection.selected_session = Some(v.connection.sessions[0].clone());
}

fn assert_no_spawn(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientRequest>) {
    while let Ok(request) = rx.try_recv() {
        assert!(!matches!(request, ClientRequest::SpawnSession { .. }));
    }
}

#[gpui_kit::test]
fn draft_session_opens_locally_with_focus_and_inherited_defaults(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        let draft = v.chat_state.draft_session.as_ref().unwrap();
        assert_eq!(draft.agent, AgentKind::Antigravity);
        assert_eq!(draft.cwd.as_deref(), Some("/projects/a"));
        assert!(v.selection.selected_session.is_none());
        assert!(
            v.inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert!(window.find("draft-harness-pill").visible());
        assert!(window.find("draft-project-pill").visible());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "New chat")
        );
        assert!(rx.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_escape_closes_picker_then_restores_unsent_prompt(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Codex);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Unsent original", window, cx)
            });
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.click("draft-harness-pill", cx);
        window.render_frame(cx);
        assert!(window.find("draft-harness-menu").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .open_picker
                .is_none()
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.press("escape", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert!(v.chat_state.draft_session.is_none());
        assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "draft-a");
        assert_eq!(
            v.inputs.prompt_input.read(cx).value().as_str(),
            "Unsent original"
        );
        assert_no_spawn(&mut rx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_pickers_and_options_are_sent_atomically(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.click("draft-harness-pill", cx);
        window.render_frame(cx);
        window.click("draft-harness-option-1", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Codex
        );
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        window.click("composer-model-1", cx);
        window.render_frame(cx);
        window.click("composer-effort-2", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.click("draft-project-none", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.draft_session.as_ref().unwrap().cwd,
            None
        );
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.click("draft-project-option-0", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .cwd
                .as_deref(),
            Some("/projects/b")
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert!(rx.try_recv().is_err());
        window.input("Build it", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        match rx.try_recv().unwrap() {
            ClientRequest::SpawnSession {
                agent,
                cwd,
                initial_prompt,
                options,
                ..
            } => {
                assert_eq!(agent, AgentKind::Codex);
                assert_eq!(cwd, "/projects/b");
                assert_eq!(initial_prompt.as_deref(), Some("Build it"));
                let options = options.unwrap();
                assert_eq!(options.model.as_deref(), Some("gpt-5.4"));
                assert_eq!(options.effort, Some(EffortLevel::High));
            }
            request => panic!("unexpected request: {request:?}"),
        }
        assert!(view.read(cx).chat_state.draft_session.is_none());
        assert!(rx.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_switching_real_session_discards_without_spawn(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Codex);
        });
        window.render_frame(cx);
        window.press("alt-t", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Codex
        );
        window.press("ctrl-2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.draft_session.is_none());
        assert!(view.read(cx).selection.selected_session.is_some());
        assert_no_spawn(&mut rx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_failed_spawn_preserves_input_and_shell_can_submit_empty(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.input("Keep this", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.draft_session.is_some());
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_str(), "Keep this");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("", window, cx));
        });
        window.click("draft-harness-pill", cx);
        window.render_frame(cx);
        window.click("draft-harness-option-3", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession { agent: AgentKind::Shell, initial_prompt: None, cwd, .. }) if cwd == "."));
        assert!(view.read(cx).chat_state.draft_session.is_none());
    }).unwrap();
}

#[gpui_kit::test]
fn draft_session_no_project_resolves_shared_parent_and_inbox_discards(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Shell);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Antigravity
        );
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.click("draft-project-none", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(
            v.resolve_draft_cwd(v.chat_state.draft_session.as_ref().unwrap()),
            "/projects"
        );
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.draft_session.is_none());
        assert_no_spawn(&mut rx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_all_supported_harness_options_and_resets(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        for (index, agent, model) in [
            (0, AgentKind::Antigravity, "gemini-4-carbon"),
            (1, AgentKind::Codex, "gpt-5.4"),
            (2, AgentKind::Claude, "sonnet"),
        ] {
            window.click("draft-harness-pill", cx);
            window.render_frame(cx);
            window.click(format!("draft-harness-option-{index}"), cx);
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.draft_options.is_default());
            window.click("attach-file-btn", cx);
            window.render_frame(cx);
            window.click("composer-model-1", cx);
            window.render_frame(cx);
            window.click("composer-permission-2", cx);
            window.render_frame(cx);
            let options = view.read(cx).spawn_composer_options(agent).unwrap();
            assert_eq!(options.model.as_deref(), Some(model));
            assert_eq!(options.permission, Some(PermissionLevel::Auto));
            if agent != AgentKind::Claude {
                assert!(
                    view.read(cx)
                        .spawn_composer_options(AgentKind::Claude)
                        .is_none()
                );
            }
            window.press("escape", cx);
            window.render_frame(cx);
        }
        assert!(rx.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_empty_ai_is_local_and_attachment_only_spawns_once(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(rx.try_recv().is_err());
        assert!(view.read(cx).chat_state.draft_session.is_some());
        view.update(cx, |v, _| {
            v.chat_state.pending_attachments.push(StagedAttachment {
                path: PathBuf::from("/tmp/draft-image.png"),
                is_image: true,
                size_bytes: 12,
                inserted_token: "draft-image.png".into(),
            });
        });
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession {
            agent: AgentKind::Antigravity, initial_prompt: Some(prompt), ..
        }) if prompt == "/tmp/draft-image.png"));
        assert!(view.read(cx).chat_state.pending_attachments.is_empty());
        window.press("enter", cx);
        assert!(rx.try_recv().is_err());
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Antigravity
        );
    })
    .unwrap();
}
