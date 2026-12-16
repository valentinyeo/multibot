use super::*;

fn exercise_provider_switch(cx: &mut TestAppContext, composer: bool) {
    use multibot_proto::{HandoverContext, HarnessChoice};
    let mut choices = HarnessChoice::defaults();
    choices.push(HarnessChoice {
        agent: AgentKind::Pi,
        model: Some("custom/fast".into()),
        label: "Pi · custom · fast".into(),
    });
    for (index, target) in choices.iter().cloned().enumerate() {
        let (handle, view) = open_test_chat_window(cx);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        cx.update_window(handle, |_, window, cx| {
            let previous = SessionSummary {
                id: format!("old-{index}"),
                agent: if target.agent == AgentKind::Claude {
                    AgentKind::Codex
                } else {
                    AgentKind::Claude
                },
                title: "Release planning".into(),
                cwd: Some("/repo/multibot".into()),
                workspace: Some("Build".into()),
                ..Default::default()
            };
            let history = vec![ChatMessage {
                id: "old-message".into(),
                text: "Keep the GPU invariant.".into(),
                ..Default::default()
            }];
            let workspace_id = view.update(cx, |v, cx| {
                v.connection.daemon_tx = Some(tx.clone());
                v.chat_state
                    .harness_choices
                    .insert("local".into(), choices.clone());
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
                v.sidebar_state.workspace_store.favorites.insert(key);
                v.sync_sessions_to_shared(cx);
                v.sync_workspace_to_shared(cx);
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("my draft", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
                ws.id
            });
            window.render_frame(cx);
            if composer {
                window.click("attach-file-btn", cx);
                window.render_frame(cx);
                assert!(window.find("composer-provider").visible());
                window.click("composer-provider", cx);
            } else {
                window.press("ctrl-k", cx);
                window.render_frame(cx);
                window.input("switch provider", cx);
                window.render_frame(cx);
                window.press("enter", cx);
            }
            window.render_frame(cx);
            assert!(matches!(
                view.read(cx).palette_state.mode,
                crate::palette::PaletteMode::ProviderPicker
            ));
            for i in 0..choices.len() {
                assert!(window.find(format!("pal-provider-{i}")).visible());
            }
            for _ in 0..index {
                window.press("down", cx);
            }
            window.press("enter", cx);
            let mut switch = None;
            while let Ok(request) = rx.try_recv() {
                if let ClientRequest::SwitchHarness {
                    session,
                    target: chosen,
                    context,
                } = request
                {
                    assert_eq!(chosen, target);
                    assert_eq!(session.title, previous.title);
                    assert_eq!(session.cwd, previous.cwd);
                    assert_eq!(session.workspace, previous.workspace);
                    assert_eq!(context, HandoverContext::from_messages(&history));
                    switch = Some(session);
                }
            }
            assert!(switch.is_some());
            let next = SessionSummary {
                id: format!("new-{index}"),
                agent: target.agent,
                model: target.model.clone(),
                ..previous.clone()
            };
            view.update(cx, |v, cx| {
                v.handle_daemon_server_event(
                    multibot_proto::ServerEvent::HarnessSwitched {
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
            assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), "my draft");
            let key = v.session_key_for(&next);
            assert_eq!(
                v.sidebar_state.workspace_store.effective_workspace_id(&key),
                workspace_id
            );
            assert!(v.sidebar_state.workspace_store.favorites.contains(&key));
            assert!(!v.connection.sessions.iter().any(|s| s.id == previous.id));
            view.update(cx, |v, cx| v.send_current_prompt(window, cx));
            let mut sent = false;
            while let Ok(request) = rx.try_recv() {
                if let ClientRequest::SendPrompt {
                    session_id,
                    text,
                    options,
                    ..
                } = request
                {
                    assert_eq!(session_id, next.id);
                    assert_eq!(text, "my draft");
                    assert_eq!(options.and_then(|o| o.model), target.model);
                    sent = true;
                }
            }
            assert!(sent);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn provider_switch_palette_preserves_chat_and_workspace(cx: &mut TestAppContext) {
    exercise_provider_switch(cx, false);
}

#[gpui_kit::test]
fn provider_switch_composer_preserves_chat_and_workspace(cx: &mut TestAppContext) {
    exercise_provider_switch(cx, true);
}

#[gpui_kit::test]
fn providers_switch_preserves_options_on_next_turn(cx: &mut TestAppContext) {
    let agents = [
        AgentKind::Antigravity,
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Pi,
    ];
    for source in agents {
        for target in agents.into_iter().chain([AgentKind::Cursor]) {
            for effort in [EffortLevel::High, EffortLevel::Max] {
                for permission in [PermissionLevel::Ask, PermissionLevel::Auto] {
                    let (handle, view) = open_test_chat_window(cx);
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                    cx.update_window(handle, |_, window, cx| {
                        let previous = SessionSummary {
                            id: format!("old-{source:?}-{target:?}-{effort:?}-{permission:?}"),
                            agent: source,
                            model: Some("old-model".into()),
                            ..Default::default()
                        };
                        let next = SessionSummary {
                            id: format!("new-{source:?}-{target:?}-{effort:?}-{permission:?}"),
                            agent: target,
                            model: target.capabilities().model.then(|| "target-model".into()),
                            ..Default::default()
                        };
                        let expected = SessionOptions {
                            model: next.model.clone(),
                            effort: target.capabilities().effort.then_some(effort),
                            permission: Some(permission),
                        };
                        view.update(cx, |v, cx| {
                            v.connection.daemon_tx = Some(tx);
                            v.connection.sessions = vec![previous.clone()];
                            v.selection.selected_session = Some(previous.clone());
                            v.update_composer_options(
                                |o| {
                                    *o = SessionOptions {
                                        model: previous.model.clone(),
                                        effort: Some(effort),
                                        permission: Some(permission),
                                    }
                                },
                                cx,
                            );
                            v.sync_sessions_to_shared(cx);
                            v.handle_daemon_server_event(
                                multibot_proto::ServerEvent::HarnessSwitched {
                                    previous: previous.clone(),
                                    session: next.clone(),
                                },
                                cx,
                            );
                            assert_eq!(v.composer_options_for(&next), Some(expected.clone()));
                            assert!(
                                !v.chat_state
                                    .composer_options
                                    .contains_key(&v.session_key_for(&previous))
                            );
                            if target == AgentKind::Cursor {
                                assert!(
                                    v.notice
                                        .as_deref()
                                        .unwrap()
                                        .contains("Effort reset (not supported by Cursor)")
                                );
                            } else {
                                assert_eq!(
                                    v.notice.as_deref(),
                                    Some(
                                        format!(
                                            "Switched to {}. Conversation preserved.",
                                            target.label()
                                        )
                                        .as_str()
                                    )
                                );
                            }
                            v.apply_pending_draft(window, cx);
                            v.inputs.prompt_input.update(cx, |input, cx| {
                                input.set_value("keep my options", window, cx)
                            });
                            v.send_current_prompt(window, cx);
                        });
                        let mut sent = false;
                        while let Ok(request) = rx.try_recv() {
                            if let ClientRequest::SendPrompt {
                                session_id,
                                options,
                                ..
                            } = request
                            {
                                assert_eq!(session_id, next.id);
                                assert_eq!(options, Some(expected.clone()));
                                sent = true;
                            }
                        }
                        assert!(sent, "{source:?} -> {target:?}, {effort:?}, {permission:?}; notice={:?}; input={:?}", view.read(cx).notice, view.read(cx).inputs.prompt_input.read(cx).value());
                    })
                    .unwrap();
                }
            }
        }
    }
}

#[gpui_kit::test]
fn providers_background_switch_carries_reported_effort_without_forcing_defaults(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            for effort in [None, Some(EffortLevel::Max)] {
                let previous = SessionSummary {
                    id: "background-old".into(),
                    agent: AgentKind::Pi,
                    effort,
                    ..Default::default()
                };
                let next = SessionSummary {
                    id: "background-new".into(),
                    agent: AgentKind::Claude,
                    model: Some("sonnet".into()),
                    ..Default::default()
                };
                v.selection.selected_session = Some(SessionSummary {
                    id: "other".into(),
                    ..Default::default()
                });
                v.apply_harness_switch("local", previous, next.clone(), cx);
                assert_eq!(
                    v.composer_options_for(&next),
                    Some(SessionOptions {
                        model: next.model.clone(),
                        effort,
                        permission: None
                    })
                );
                assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "other");
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn restart_session_reuses_same_harness_and_preserves_conversation(cx: &mut TestAppContext) {
    use multibot_proto::{HandoverContext, HarnessChoice};
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let previous = SessionSummary {
            id: "restart-old".into(),
            agent: AgentKind::Claude,
            model: Some("sonnet".into()),
            title: "Release planning".into(),
            cwd: Some("/repo/multibot".into()),
            source_path: "/tmp/restart-old.jsonl".into(),
            ..Default::default()
        };
        let history = vec![ChatMessage {
            id: "old-message".into(),
            text: "Keep the GPU invariant.".into(),
            ..Default::default()
        }];
        let expected_target = HarnessChoice {
            agent: AgentKind::Claude,
            model: Some("sonnet".into()),
            label: AgentKind::Claude.label().into(),
        };
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx.clone());
            v.connection.sessions = vec![previous.clone()];
            v.selection.selected_session = Some(previous.clone());
            v.history.messages = history.clone();
            let key = v.session_key_for(&previous);
            v.chat_state.composer_options.insert(
                key,
                SessionOptions {
                    model: Some("sonnet".into()),
                    ..Default::default()
                },
            );
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Session: Restart session", cx);
        window.press("enter", cx);
        window.render_frame(cx);

        let mut switch = None;
        while let Ok(request) = rx.try_recv() {
            if let ClientRequest::SwitchHarness {
                session,
                target,
                context,
            } = request
            {
                assert_eq!(session.id, previous.id);
                assert_eq!(target, expected_target);
                assert_eq!(context, HandoverContext::from_messages(&history));
                switch = Some(target);
            }
        }
        assert!(switch.is_some(), "restart must send SwitchHarness");
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.chat_state.pending_harness_switch.as_deref(),
                Some("restart-old")
            );
            assert_eq!(v.notice.as_deref(), Some("Restarting session…"));
        });

        let next = SessionSummary {
            id: "restart-new".into(),
            ..previous.clone()
        };
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::HarnessSwitched {
                    previous: previous.clone(),
                    session: next.clone(),
                },
                cx,
            )
        });
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.selection.selected_session.as_ref(), Some(&next));
            assert_eq!(v.history.messages, history);
            assert_eq!(
                v.notice.as_deref(),
                Some("Restarted Claude session. Conversation preserved.")
            );
            assert!(v.chat_state.pending_harness_switch.is_none());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn restart_claude_session_does_not_pass_formatted_display_model_name(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let previous = SessionSummary {
            id: "restart-display-old".into(),
            agent: AgentKind::Claude,
            model: Some("Opus 5.5".into()),
            cwd: Some("/repo/multibot".into()),
            source_path: "/tmp/restart-display-old.jsonl".into(),
            ..Default::default()
        };
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx.clone());
            v.connection.sessions = vec![previous.clone()];
            v.selection.selected_session = Some(previous.clone());
            assert!(v.active_composer_options().model.is_none());
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Session: Restart session", cx);
        window.press("enter", cx);
        window.render_frame(cx);

        let mut switched = false;
        while let Ok(request) = rx.try_recv() {
            if let ClientRequest::SwitchHarness {
                session, target, ..
            } = request
            {
                assert_eq!(session.id, previous.id);
                assert_eq!(target.agent, AgentKind::Claude);
                assert_eq!(target.model, None);
                switched = true;
            }
        }
        assert!(switched, "restart must send SwitchHarness");

        let next = SessionSummary {
            id: "restart-display-new".into(),
            model: None,
            ..previous.clone()
        };
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::HarnessSwitched {
                    previous: previous.clone(),
                    session: next.clone(),
                },
                cx,
            );
        });
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.selection.selected_session.as_ref(), Some(&next));
            assert_eq!(
                v.notice.as_deref(),
                Some("Restarted Claude session. Conversation preserved.")
            );
            assert_eq!(
                v.chat_state.composer_options[&v.session_key_for(&next)].model,
                None
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn providers_switch_does_not_store_display_model_from_older_daemon(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let previous = SessionSummary {
                id: "legacy-model-old".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let next = SessionSummary {
                id: "legacy-model-new".into(),
                model: Some("Opus 5.5".into()),
                ..previous.clone()
            };
            v.chat_state.composer_options.insert(
                v.session_key_for(&previous),
                SessionOptions {
                    model: Some("sonnet".into()),
                    ..Default::default()
                },
            );
            v.apply_harness_switch("local", previous, next.clone(), cx);
            assert_eq!(
                v.chat_state.composer_options[&v.session_key_for(&next)].model,
                None
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn in_place_restart_keeps_identity_scrollback_workspace_and_draft(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let previous = SessionSummary {
            id: "chat-1".into(),
            agent: AgentKind::Claude,
            title: "Release planning".into(),
            cwd: Some("/repo/multibot".into()),
            source_path: "/old/thread.jsonl".into(),
            workspace: Some("Build".into()),
            context_tokens: Some(1234),
            ..Default::default()
        };
        let next = SessionSummary {
            source_path: "/new/thread.jsonl".into(),
            context_tokens: Some(0),
            ..previous.clone()
        };
        let history = vec![ChatMessage {
            id: "old-message".into(),
            text: "Keep the scrollback.".into(),
            ..Default::default()
        }];
        let workspace_id = view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx.clone());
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
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("keep my draft", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
            ws.id
        });
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::HarnessSwitched {
                    previous: previous.clone(),
                    session: next.clone(),
                },
                cx,
            );
        });
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.selection.selected_session.as_ref(), Some(&next));
        assert_eq!(v.history.messages, history);
        assert_eq!(
            v.inputs.prompt_input.read(cx).value().as_ref(),
            "keep my draft"
        );
        let key = v.session_key_for(&next);
        assert_eq!(
            v.sidebar_state.workspace_store.effective_workspace_id(&key),
            workspace_id
        );
        assert_eq!(v.connection.sessions.len(), 1);
        assert_eq!(v.connection.sessions[0].id, next.id);
        assert_eq!(v.connection.sessions[0].source_path, next.source_path);
        assert_eq!(v.connection.sessions[0].context_tokens, Some(0));
        if let Some(cached) = v
            .history
            .chat_cache
            .get(&multibot_core::cache::CacheKey::new(
                "local",
                next.agent,
                &next.id,
            ))
            .cloned()
        {
            assert_eq!(cached.source_path, next.source_path);
            assert!(cached.probe_sha256.is_none());
        }
        let mut requests = Vec::new();
        while let Ok(request) = rx.try_recv() {
            requests.push(request);
        }
        assert!(
            requests.iter().any(|request| matches!(
                request,
                ClientRequest::WatchSession {
                    session_id,
                    source_path,
                    ..
                } if session_id == "chat-1" && source_path == "/new/thread.jsonl"
            )),
            "in-place restart must re-watch the new transcript: {requests:?}"
        );
    })
    .unwrap();
}
