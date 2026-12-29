use super::*;

#[gpui_kit::test]
fn composer_options_highlight_reported_values_without_creating_overrides(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        for (agent, model, effort, model_id, effort_id) in [
            (
                AgentKind::Claude,
                Some("claude-sonnet-4-6"),
                Some(EffortLevel::Medium),
                1,
                1,
            ),
            (
                AgentKind::Codex,
                Some("gpt-5.4"),
                Some(EffortLevel::High),
                1,
                2,
            ),
            (
                AgentKind::Antigravity,
                Some("gemini-4-neon-xhigh"),
                Some(EffortLevel::Max),
                0,
                3,
            ),
            (
                AgentKind::Claude,
                Some("claude-haiku-4-5"),
                Some(EffortLevel::Medium),
                3,
                1,
            ),
        ] {
            let session = SessionSummary {
                id: "reported-model".into(),
                agent,
                model: model.map(str::to_string),
                effort,
                ..Default::default()
            };
            view.update(cx, |v, cx| {
                v.selection.selected_session = Some(session.clone());
                v.chat_state.composer_menu_open = false;
                cx.notify();
            });
            window.render_frame(cx);
            window.click("attach-file-btn", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find(format!("composer-model-{model_id}")).checked(),
                Some(true)
            );
            assert_eq!(
                window
                    .find(format!("composer-effort-{effort_id}"))
                    .checked(),
                Some(true)
            );
            for text in gpui_kit::base::test_support::texts(window) {
                if text
                    .path()
                    .contains(&gpui_kit::ElementId::from("composer-options"))
                {
                    assert_ne!(text.text(), "Default");
                }
            }
            if model == Some("claude-haiku-4-5") {
                assert_eq!(window.find("composer-model-3").label(), Some("Haiku"));
            }
            window.click(format!("composer-model-{model_id}"), cx);
            window.render_frame(cx);
            window.click(format!("composer-effort-{effort_id}"), cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).composer_options_for(&session), None);
            assert!(view.read(cx).chat_state.composer_options.is_empty());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_options_clicking_a_highlighted_chip_records_the_override_when_nothing_was_reported(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        for (agent, model_id, model, effort_id, effort) in [
            (AgentKind::Claude, 0, "opus", 1, EffortLevel::Medium),
            (AgentKind::Codex, 0, "gpt-6.1-sol", 1, EffortLevel::Medium),
            (
                AgentKind::Antigravity,
                0,
                "gemini-4-neon",
                2,
                EffortLevel::High,
            ),
        ] {
            let session = SessionSummary {
                id: "unreported-model".into(),
                agent,
                ..Default::default()
            };
            view.update(cx, |v, cx| {
                v.selection.selected_session = Some(session.clone());
                v.chat_state.composer_options.clear();
                v.chat_state.composer_menu_open = false;
                cx.notify();
            });
            window.render_frame(cx);
            window.click("attach-file-btn", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find(format!("composer-model-{model_id}")).checked(),
                Some(true)
            );
            assert_eq!(
                window
                    .find(format!("composer-effort-{effort_id}"))
                    .checked(),
                Some(true)
            );
            // The host reported nothing, so the chips must not claim a `Default` either.
            for text in gpui_kit::base::test_support::texts(window) {
                if text
                    .path()
                    .contains(&gpui_kit::ElementId::from("composer-options"))
                {
                    assert_ne!(text.text(), "Default");
                }
            }
            window.click(format!("composer-model-{model_id}"), cx);
            window.render_frame(cx);
            window.click(format!("composer-effort-{effort_id}"), cx);
            window.render_frame(cx);
            // Without a reported model the click is the only way to reach `--model`, so it
            // must record an explicit override even for the chip that looks selected.
            assert_eq!(
                view.read(cx).composer_options_for(&session),
                Some(SessionOptions {
                    model: Some(model.into()),
                    effort: Some(effort),
                    permission: None,
                })
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_options_unsupported_agents_show_disabled_reported_model(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        for agent in [AgentKind::Cursor] {
            for model in [Some("custom-model"), None] {
                view.update(cx, |v, cx| {
                    v.selection.selected_session = Some(SessionSummary {
                        id: "unsupported".into(),
                        agent,
                        model: model.map(str::to_string),
                        ..Default::default()
                    });
                    v.chat_state.composer_menu_open = true;
                    cx.notify();
                });
                window.render_frame(cx);
                let pill = window.find("composer-model-0");
                assert_eq!(pill.disabled(), Some(true));
                assert_eq!(
                    pill.label(),
                    Some(if model.is_some() {
                        "custom model"
                    } else {
                        "System default"
                    })
                );
                assert!(view.read(cx).active_composer_options().is_default());
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_options_codex_uses_host_default_and_clicking_first_model_sends_override(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let session = SessionSummary {
        id: "codex-host-default".into(),
        agent: AgentKind::Codex,
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx.clone());
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            v.chat_state.harness_models.insert(
                "local".into(),
                vec![
                    multibot_proto::ModelChoice {
                        agent: AgentKind::Codex,
                        id: "gpt-6.3-astra".into(),
                        label: "GPT-6.3-Astra".into(),
                        is_default: false,
                    },
                    multibot_proto::ModelChoice {
                        agent: AgentKind::Codex,
                        id: "gpt-6.1-sol".into(),
                        label: "GPT-6.1-Sol".into(),
                        is_default: true,
                    },
                ],
            );
            v.chat_state.composer_menu_open = true;
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("next turn", window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(
            window.find("composer-model-0").label(),
            Some("GPT-6.3-Astra")
        );
        assert_eq!(
            window.find("composer-model-1").checked(),
            Some(true),
            "the model Codex is configured to run is highlighted, not list order"
        );
        assert_eq!(window.find("composer-model-0").checked(), Some(false));
        assert_eq!(view.read(cx).composer_options_for(&session), None);
        window.click("composer-model-0", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-model-0").checked(), Some(true));
        assert_eq!(window.find("composer-model-1").checked(), Some(false));
        view.update(cx, |v, _| {
            assert_eq!(
                v.composer_options_for(&session).and_then(|o| o.model),
                Some("gpt-6.3-astra".into())
            );
        });
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions {
                ref session_id,
                ref options,
                ..
            }) if session_id == "codex-host-default"
                && options.model.as_deref() == Some("gpt-6.3-astra")
        ));
        window.click("attach-file-btn", cx);
        window.click("send-prompt", cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SendPrompt { options: Some(ref o), .. })
                if o.model.as_deref() == Some("gpt-6.3-astra")
        ));
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_options_clicking_the_first_model_records_an_override_without_a_host_default(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let session = SessionSummary {
        id: "codex-no-default".into(),
        agent: AgentKind::Codex,
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            v.chat_state.harness_models.insert(
                "local".into(),
                vec![
                    multibot_proto::ModelChoice {
                        agent: AgentKind::Codex,
                        id: "gpt-6.3-astra".into(),
                        label: "GPT-6.3-Astra".into(),
                        is_default: false,
                    },
                    multibot_proto::ModelChoice {
                        agent: AgentKind::Codex,
                        id: "gpt-6.1-sol".into(),
                        label: "GPT-6.1-Sol".into(),
                        is_default: false,
                    },
                ],
            );
            v.chat_state.composer_menu_open = true;
            cx.notify();
        });
        window.render_frame(cx);
        // With no reported model and no host default, the first chip looks selected. Before
        // MBRU-460 clicking it was dropped, so `--model` never reached `codex exec`.
        assert_eq!(window.find("composer-model-0").checked(), Some(true));
        window.click("composer-model-0", cx);
        window.render_frame(cx);
        view.update(cx, |v, _| {
            assert_eq!(
                v.composer_options_for(&session).and_then(|o| o.model),
                Some("gpt-6.3-astra".into())
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_options_clicks_preserve_draft_and_forward_send_queue_and_spawn(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let session = SessionSummary {
        id: "composer-controls".into(),
        agent: AgentKind::Claude,
        model: Some("claude-sonnet-4-6".into()),
        ..Default::default()
    };
    let expected = SessionOptions {
        model: Some("opus".into()),
        effort: Some(EffortLevel::Max),
        permission: Some(PermissionLevel::Auto),
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx.clone());
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("my draft", window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("composer-options").is_none());
        assert!(window.try_find("composer-options-summary").is_none());
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert!(window.find("composer-options").visible());
        assert_eq!(window.find("composer-effort-3").label(), Some("Max"));
        for (id, default_id) in [
            ("composer-model-0", "composer-model-1"),
            ("composer-effort-3", "composer-effort-1"),
            ("composer-permission-2", "composer-permission-0"),
        ] {
            assert_eq!(window.find(default_id).checked(), Some(true));
            assert_eq!(window.find(id).checked(), Some(false));
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).checked(), Some(true));
            assert_eq!(window.find(default_id).checked(), Some(false));
        }
        assert!(window.try_find("composer-options-summary").is_some());
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions { ref options, .. })
                if options.model.as_deref() == Some("opus") && options.effort.is_none()
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions { ref options, .. })
                if options.model.as_deref() == Some("opus")
                    && options.effort == Some(EffortLevel::Max)
        ));
        view.update(cx, |v, cx| {
            assert_eq!(v.active_composer_options(), expected);
            assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), "my draft");
            assert!(!v.slash_picker_state.open);
        });
        window.click("attach-file-btn", cx);
        window.click("send-prompt", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, options: Some(ref o), .. }) if text == "my draft" && o == &expected));
        view.update(cx, |v, cx| {
            let mut working = session.clone();
            working.working = true;
            v.settings.queue_while_working = true;
            v.send_or_queue_prompt(&working, "q1".into(), "queued".into());
            assert!(rx.try_recv().is_err());
            assert_eq!(v.outbox.chat_outbox.entries.last().unwrap().options.as_ref(), Some(&expected));
            assert!(v.spawn_new_session(AgentKind::Claude, ".".into(), None, Some("new chat".into()), cx));
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession { options: Some(ref o), .. }) if o == &expected));
            let spawned = SessionSummary { id: "new-composer-session".into(), agent: AgentKind::Claude, ..Default::default() };
            v.handle_daemon_server_event(multibot_proto::ServerEvent::SessionSpawned { session: spawned.clone() }, cx);
            assert_eq!(v.composer_options_for(&spawned), Some(expected.clone()));
            assert_eq!(v.spawn_composer_options(AgentKind::Codex), None, "Never send Claude model overrides to Codex");
        });
    }).unwrap();
}

#[gpui_kit::test]
fn composer_options_codex_and_antigravity_clicks_forward_exact_overrides(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        for (agent, reported, target, model_id) in [
            (AgentKind::Codex, "gpt-5.4", "gpt-5.3-codex", 2),
            (AgentKind::Antigravity, "gemini-4-neon-xhigh", "gemini-4-carbon", 1),
        ] {
            let session = SessionSummary {
                id: format!("forward-{model_id}"), agent, model: Some(reported.into()),
                effort: Some(EffortLevel::High), ..Default::default()
            };
            view.update(cx, |v, cx| {
                v.connection.daemon_tx = Some(tx.clone());
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = Some(session.clone());
                v.chat_state.composer_menu_open = true;
                v.inputs.prompt_input.update(cx, |input, cx| input.set_value("next turn", window, cx));
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(view.read(cx).composer_options_for(&session), None);
            window.click(format!("composer-model-{model_id}"), cx);
            window.render_frame(cx);
            window.click("composer-effort-0", cx);
            window.render_frame(cx);
            assert_eq!(window.find(format!("composer-model-{model_id}")).checked(), Some(true));
            assert_eq!(window.find("composer-effort-0").checked(), Some(true));
            let expected = SessionOptions {
                model: Some(target.into()), effort: Some(EffortLevel::Low), permission: None
            };
            let expected_session_id = format!("forward-{model_id}");
            assert!(matches!(
                rx.try_recv(),
                Ok(ClientRequest::SetSessionOptions {
                    ref session_id,
                    ref options,
                    ..
                }) if session_id.as_str() == expected_session_id.as_str()
                    && options.model.as_deref() == Some(target)
                    && options.effort.is_none()
            ));
            assert!(matches!(
                rx.try_recv(),
                Ok(ClientRequest::SetSessionOptions {
                    ref session_id,
                    ref options,
                    ..
                }) if session_id.as_str() == expected_session_id.as_str()
                    && options.model.as_deref() == Some(target)
                    && options.effort == Some(EffortLevel::Low)
            ));
            window.click("attach-file-btn", cx);
            window.click("send-prompt", cx);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { options: Some(ref o), .. }) if o == &expected));
            view.update(cx, |v, cx| {
                assert!(v.spawn_new_session(agent, ".".into(), None, Some("new chat".into()), cx));
                assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession { options: Some(ref o), .. }) if o == &expected));
            });
        }
    }).unwrap();
}

#[gpui_kit::test]
fn composer_options_are_session_and_host_scoped_and_can_switch_back(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let session = SessionSummary {
        id: "same-id".into(),
        agent: AgentKind::Codex,
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(session.clone());
            v.connection.connected_host = Some("host-a".into());
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        for id in [
            "composer-model-2",
            "composer-effort-3",
            "composer-permission-1",
        ] {
            window.click(id, cx);
        }
        let selected = SessionOptions {
            model: Some("gpt-5.3-codex".into()),
            effort: Some(EffortLevel::Max),
            permission: Some(PermissionLevel::Ask),
        };
        view.update(cx, |v, cx| {
            assert_eq!(v.active_composer_options(), selected);
            assert!(v.inputs.prompt_input.read(cx).value().is_empty());
            v.selection.selected_session.as_mut().unwrap().id = "another-session".into();
            assert!(v.active_composer_options().is_default());
            v.selection.selected_session = Some(session.clone());
            v.connection.connected_host = Some("host-b".into());
            assert!(v.active_composer_options().is_default());
            v.connection.connected_host = Some("host-a".into());
            assert_eq!(v.active_composer_options(), selected);
            cx.notify();
        });
        window.render_frame(cx);
        for id in [
            "composer-model-0",
            "composer-effort-1",
            "composer-permission-0",
        ] {
            window.click(id, cx);
        }
        window.render_frame(cx);
        assert!(window.try_find("composer-options-summary").is_some());
        view.update(cx, |v, cx| {
            assert_eq!(
                v.composer_options_for(&session),
                Some(SessionOptions {
                    model: Some("gpt-6.1-sol".into()),
                    effort: Some(EffortLevel::Medium),
                    permission: None,
                })
            );
            assert!(v.inputs.prompt_input.read(cx).value().is_empty());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_options_without_a_session_apply_to_new_claude_chats(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.click("composer-model-1", cx);
        window.click("composer-effort-0", cx);
        window.click("composer-permission-1", cx);
        view.update(cx, |v, cx| {
            let expected = SessionOptions {
                model: Some("sonnet".into()),
                effort: Some(EffortLevel::Low),
                permission: Some(PermissionLevel::Ask),
            };
            assert_eq!(v.spawn_composer_options(AgentKind::Claude), Some(expected));
            assert_eq!(v.spawn_composer_options(AgentKind::Codex), None);
            assert_eq!(v.spawn_composer_options(AgentKind::Antigravity), None);
            assert!(v.inputs.prompt_input.read(cx).value().is_empty());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_options_offline_snapshot_and_antigravity_controls(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let session = SessionSummary {
        id: "offline-controls".into(),
        agent: AgentKind::Claude,
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(session.clone());
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = None;
            v.outbox.persist_outbox_to_disk = false;
            v.outbox.shared_chat_outbox.lock().unwrap().persist_to_disk = false;
            v.update_composer_options(|o| o.model = Some("sonnet".into()), cx);
            v.send_or_queue_prompt(&session, "offline-message".into(), "offline draft".into());
            v.update_composer_options(|o| o.model = Some("opus".into()), cx);
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            v.connection.daemon_tx = Some(tx);
            assert_eq!(v.flush_outbox_for_current_host(), 1);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { options: Some(SessionOptions { model: Some(ref m), .. }), .. }) if m == "sonnet"));
            v.selection.selected_session = Some(SessionSummary { id: "agy-controls".into(), agent: AgentKind::Antigravity, ..Default::default() });
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        for id in ["composer-model-0", "composer-effort-0", "composer-permission-1"] {
            assert_ne!(window.find(id).disabled(), Some(true));
        }
        view.update(cx, |v, _| assert!(v.active_composer_options().is_default()));
    }).unwrap();
}

#[gpui_kit::test]
fn antigravity_composer_chips_and_palette_forward_options(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let session = SessionSummary {
        id: "agy-switch-controls".into(),
        agent: AgentKind::Antigravity,
        model: Some("gemini-4-carbon-medium".into()),
        ..Default::default()
    };
    let expected = SessionOptions {
        model: Some("gemini-4-neon".into()),
        effort: Some(EffortLevel::Max),
        permission: Some(PermissionLevel::Auto),
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("use these settings", window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        for (prefix, count) in [("model", 5), ("effort", 4), ("permission", 3)] {
            for index in 0..count {
                let chip = window.find(format!("composer-{prefix}-{index}"));
                assert_ne!(chip.disabled(), Some(true));
                let menu = window.find("composer-options").bounds();
                assert!(chip.bounds().left() >= menu.left());
                assert!(chip.bounds().right() <= menu.right());
            }
        }
        for id in ["composer-model-0", "composer-effort-3", "composer-permission-2"] {
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).checked(), Some(true));
        }
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions { ref options, .. })
                if options.model.as_deref() == Some("gemini-4-neon") && options.effort.is_none()
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions { ref options, .. })
                if options.model.as_deref() == Some("gemini-4-neon")
                    && options.effort == Some(EffortLevel::Max)
        ));
        view.update(cx, |v, _| {
            assert_eq!(v.active_composer_options(), expected);
            assert_eq!(v.spawn_composer_options(AgentKind::Antigravity), Some(expected.clone()));
        });
        window.click("attach-file-btn", cx);
        window.click("send-prompt", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { options: Some(ref o), .. }) if o == &expected));
        window.press("ctrl-k", cx);
        window.input("Change permission mode", cx);
        window.render_frame(cx);
        assert!(window.find("pal-cmd-permission-mode").visible());
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(view.read(cx).palette_state.mode, crate::palette::PaletteMode::PermissionPicker));
        window.click("pal-permission-ask", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_composer_options().permission, Some(PermissionLevel::Ask));
        window.press("ctrl-k", cx);
        window.press("escape", cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-permission-1").checked(), Some(true));
    }).unwrap();
}

#[gpui_kit::test]
fn composer_options_pi_chips_and_palette_forward_options(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let session = SessionSummary {
        id: "pi-switch-controls".into(),
        agent: AgentKind::Pi,
        model: Some("custom/reported".into()),
        ..Default::default()
    };
    let expected = SessionOptions {
        model: Some("custom/fast".into()),
        effort: Some(EffortLevel::Max),
        permission: Some(PermissionLevel::Auto),
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.chat_state.harness_choices.insert("local".into(), vec![
                multibot_proto::HarnessChoice { agent: AgentKind::Pi, model: Some("custom/fast".into()), label: "Fast".into() },
                multibot_proto::HarnessChoice { agent: AgentKind::Pi, model: Some("custom/deep".into()), label: "Deep".into() },
                multibot_proto::HarnessChoice { agent: AgentKind::Pi, model: Some("custom/fast".into()), label: "Duplicate".into() },
            ]);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("use these settings", window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ListHarnesses)));
        assert!(window.try_find("composer-model-3").is_none(), "Duplicate models must not be listed");
        for (prefix, count) in [("model", 3), ("effort", 4), ("permission", 3)] {
            for index in 0..count {
                let chip = window.find(format!("composer-{prefix}-{index}"));
                assert_ne!(chip.disabled(), Some(true));
                let menu = window.find("composer-options").bounds();
                assert!(chip.bounds().left() >= menu.left());
                assert!(chip.bounds().right() <= menu.right());
            }
        }
        for id in ["composer-model-0", "composer-effort-3", "composer-permission-2"] {
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).checked(), Some(true));
        }
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions { ref options, .. })
                if options.model.as_deref() == Some("custom/fast") && options.effort.is_none()
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions { ref options, .. })
                if options.model.as_deref() == Some("custom/fast")
                    && options.effort == Some(EffortLevel::Max)
        ));
        view.update(cx, |v, _| {
            assert_eq!(v.active_composer_options(), expected);
            assert_eq!(v.spawn_composer_options(AgentKind::Pi), Some(expected.clone()));
        });
        window.click("attach-file-btn", cx);
        window.click("send-prompt", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { options: Some(ref o), .. }) if o == &expected));
        window.press("ctrl-k", cx);
        window.input("Change permission mode", cx);
        window.render_frame(cx);
        assert!(window.find("pal-cmd-permission-mode").visible());
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(view.read(cx).palette_state.mode, crate::palette::PaletteMode::PermissionPicker));
        window.click("pal-permission-ask", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_composer_options().permission, Some(PermissionLevel::Ask));
        window.press("ctrl-k", cx);
        window.press("escape", cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-permission-1").checked(), Some(true));
    }).unwrap();
}

#[gpui_kit::test]
fn composer_menu_floats_over_queue_without_moving_it(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    for (width, fullscreen) in [(1080.0, false), (1440.0, false), (1440.0, true)] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(900.0)));
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                let session = SessionSummary {
                    id: "floating-menu-queue".into(),
                    agent: AgentKind::Claude,
                    ..Default::default()
                };
                v.settings.shell_fullscreen = fullscreen;
                v.set_sidebar_mode_synced(multibot_core::SidebarMode::Hidden, cx);
                v.chat_state.queued_prompts.insert(
                    v.session_key_for(&session),
                    vec![QueuedTrayRow {
                        message_id: "queued".into(),
                        preview: "> Built **[MBRU-155](https://example.com)**\n\nmy clean reply".into(),
                        full_text: "> Built **[MBRU-155](https://example.com)**\n\nmy clean reply".into(),
                    }],
                );
                v.selection.selected_session = Some(session);
                v.chat_state.composer_menu_open = false;
                cx.notify();
            });
            window.render_frame(cx);
            let queue_before = window.find("queued-messages-bar").bounds();
            let composer_before = window.find("chat-composer-pill").bounds();
            assert_eq!(composer_before.size.width, queue_before.size.width);
            assert_eq!(composer_before.center().x, queue_before.center().x);
            for id in ["attach-file-btn", "composer-voice", "send-prompt"] {
                assert_eq!(
                    window.find(id).bounds().center().y,
                    composer_before.center().y,
                    "{id}"
                );
            }
            window.click("attach-file-btn", cx);
            window.render_frame(cx);
            assert!(window.find("composer-options").visible());
            assert_eq!(window.find("queued-messages-bar").bounds(), queue_before);
            assert_eq!(window.find("chat-composer-pill").bounds(), composer_before);
            let menu = window.find("composer-options").bounds();
            assert_eq!(menu.left(), composer_before.left());
            assert!(menu.bottom() <= composer_before.top());
            assert!(menu.top() < queue_before.bottom());
            assert!(menu.bottom() > queue_before.top());
            window.click("composer-effort-0", cx);
            window.render_frame(cx);
            assert_eq!(window.find("composer-effort-0").checked(), Some(true));
            assert_eq!(
                view.read(cx).active_composer_options().effort,
                Some(EffortLevel::Low)
            );
            window.click("attach-file-btn", cx);
            window.render_frame(cx);
            assert!(window.try_find("composer-options").is_none());
            assert_eq!(window.find("queued-messages-bar").bounds(), queue_before);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn claude_model_pills_offer_fable_and_map_reported_names_to_it(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        for (reported, expected_index) in [
            (Some("Fable 5.2"), 2),
            (Some("claude-fable-5-2"), 2),
            (None, 0),
        ] {
            let session = SessionSummary {
                id: "fable".into(),
                agent: AgentKind::Claude,
                model: reported.map(str::to_string),
                ..Default::default()
            };
            view.update(cx, |v, cx| {
                v.selection.selected_session = Some(session.clone());
                v.chat_state.composer_menu_open = false;
                cx.notify();
            });
            window.render_frame(cx);
            window.click("attach-file-btn", cx);
            window.render_frame(cx);
            assert_eq!(window.find("composer-model-2").label(), Some("Fable"));
            assert_eq!(
                window
                    .find(format!("composer-model-{expected_index}"))
                    .checked(),
                Some(true)
            );
            view.update(cx, |v, cx| {
                v.chat_state.composer_menu_open = false;
                cx.notify();
            });
            window.render_frame(cx);
        }
        // Picking Fable sends `fable` as the model id for a new Claude chat.
        view.update(cx, |v, cx| {
            v.selection.selected_session = None;
            v.chat_state.composer_menu_open = false;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-model-2").label(), Some("Fable"));
        window.click("composer-model-2", cx);
        window.render_frame(cx);
        view.update(cx, |v, _| {
            assert_eq!(v.active_composer_options().model.as_deref(), Some("fable"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn enforced_claude_permission_disables_full_access_but_keeps_ask_clickable(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let session = SessionSummary {
        id: "forced-auto".into(),
        agent: AgentKind::Claude,
        full_access_disabled: true,
        effective_permission: Some(PermissionLevel::Auto),
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            v.chat_state.composer_menu_open = true;
            cx.notify();
        });
        for permission in [None, Some(PermissionLevel::FullAccess)] {
            view.update(cx, |v, cx| v.update_composer_options(|o| o.permission = permission, cx));
            window.render_frame(cx);
            assert_eq!(window.find("composer-permission-0").disabled(), Some(true));
            assert_eq!(window.find("composer-permission-0").checked(), Some(false));
            assert_eq!(window.find("composer-permission-2").checked(), Some(true));
            assert_eq!(window.find("composer-permission-2").label(), Some("Auto"));
            window.click("composer-permission-0", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).active_composer_options().permission, permission);
            assert!(gpui_kit::base::test_support::texts(window).iter().any(|text| text.text() == "Full access is disabled on this host. Using Auto."));
            assert!(gpui_kit::base::test_support::texts(window).iter().any(|text|
                text.path().contains(&gpui_kit::ElementId::from("composer-options-summary")) && text.text() == "Auto"
            ));
        }
        window.click("composer-permission-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-permission-1").checked(), Some(true));
        assert_eq!(window.find("composer-permission-2").checked(), Some(false));
        assert_eq!(view.read(cx).active_composer_options().permission, Some(PermissionLevel::Ask));
        assert!(gpui_kit::base::test_support::texts(window).iter().any(|text| text.text() == "Full access is disabled on this host. Using Ask."));
        window.click("composer-permission-0", cx);
        assert_eq!(view.read(cx).active_composer_options().permission, Some(PermissionLevel::Ask));
        window.click("attach-file-btn", cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        window.input("Change permission mode", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(view.read(cx).palette_state.mode, crate::palette::PaletteMode::PermissionPicker));
        let rows = view.read(cx).build_palette_rows("", 0);
        assert!(!rows.iter().any(|row| matches!(row, multibot_core::workspaces::PaletteRow::Command { id, .. } if id == "pal-permission-full-access")));
        assert!(rows.iter().any(|row| matches!(row, multibot_core::workspaces::PaletteRow::Command { id, chord, .. } if id == "pal-permission-ask" && chord == "Active")));
        window.click("pal-permission-auto", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_composer_options().permission, Some(PermissionLevel::Auto));
    }).unwrap();
}

#[gpui_kit::test]
fn draft_claude_permission_policy_is_scoped_to_its_host_and_provider(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = None;
            v.connection.host_sessions = vec![(
                "restricted".into(),
                SessionSummary {
                    id: "restricted-claude".into(),
                    full_access_disabled: true,
                    effective_permission: Some(PermissionLevel::Auto),
                    ..Default::default()
                },
            )];
            v.chat_state.draft_session = Some(crate::chat_view::DraftSession {
                agent: AgentKind::Claude,
                windows_shell: Default::default(),
                cwd: None,
                host: "restricted".into(),
                workspace_id: None,
                return_session: None,
                previous_before_draft: None,
                open_picker: None,
                pending_project_dir_host: None,
            });
            v.chat_state.composer_menu_open = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("composer-permission-0").disabled(), Some(true));
        assert_eq!(window.find("composer-permission-2").checked(), Some(true));
        for (host, agent) in [
            ("other", AgentKind::Claude),
            ("restricted", AgentKind::Codex),
        ] {
            view.update(cx, |v, cx| {
                let draft = v.chat_state.draft_session.as_mut().unwrap();
                draft.host = host.into();
                draft.agent = agent;
                cx.notify();
            });
            window.render_frame(cx);
            assert_ne!(window.find("composer-permission-0").disabled(), Some(true));
            assert_eq!(window.find("composer-permission-0").checked(), Some(true));
            window.click("composer-permission-1", cx);
            window.render_frame(cx);
            assert_eq!(window.find("composer-permission-1").checked(), Some(true));
            window.click("composer-permission-0", cx);
            window.render_frame(cx);
            assert_eq!(window.find("composer-permission-0").checked(), Some(true));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_shows_all_server_discovered_codex_and_claude_models_and_matches_exact_id(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::Harnesses {
                    choices: multibot_proto::HarnessChoice::defaults(),
                    models: vec![
                        multibot_proto::ModelChoice {
                            agent: AgentKind::Codex,
                            id: "gpt-6.3-astra".into(),
                            label: "GPT-6.3-Astra".into(),
                            is_default: false,
                        },
                        multibot_proto::ModelChoice {
                            agent: AgentKind::Codex,
                            id: "gpt-6.2-sol".into(),
                            label: "GPT-6.2-Sol".into(),
                            is_default: false,
                        },
                        multibot_proto::ModelChoice {
                            agent: AgentKind::Codex,
                            id: "gpt-6.1-sol".into(),
                            label: "GPT-6.1 Sol".into(),
                            is_default: false,
                        },
                        multibot_proto::ModelChoice {
                            agent: AgentKind::Claude,
                            id: "claude-opus-5-5".into(),
                            label: "Opus 5.5".into(),
                            is_default: false,
                        },
                        multibot_proto::ModelChoice {
                            agent: AgentKind::Claude,
                            id: "claude-haiku-5-5".into(),
                            label: "Haiku 5.5".into(),
                            is_default: false,
                        },
                    ],
                    cli_versions: Default::default(),
                },
                cx,
            );
            v.connection.sessions = vec![SessionSummary {
                id: "live-codex-models".into(),
                agent: AgentKind::Codex,
                model: Some("gpt-6.2-sol".into()),
                ..Default::default()
            }];
            v.selection.selected_session = Some(v.connection.sessions[0].clone());
            v.chat_state.composer_menu_open = false;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        for (index, label) in [
            (0, "GPT-6.3-Astra"),
            (1, "GPT-6.2-Sol"),
            (2, "GPT-6.1 Sol"),
        ] {
            assert_eq!(
                window.find(format!("composer-model-{index}")).label(),
                Some(label),
                "the daemon's live catalog replaces the hardcoded list"
            );
        }
        assert!(
            window.try_find("composer-model-3").is_none(),
            "only the active harness's models are listed"
        );
        assert_eq!(window.find("composer-model-1").checked(), Some(true));
        assert_eq!(window.find("composer-model-0").checked(), Some(false));
        assert_eq!(window.find("composer-model-2").checked(), Some(false));
        window.click("composer-model-2", cx);
        window.render_frame(cx);
        view.update(cx, |v, _| {
            assert_eq!(
                v.active_composer_options().model.as_deref(),
                Some("gpt-6.1-sol")
            );
        });
        window.click("composer-model-1", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            assert_eq!(
                v.active_composer_options().model.as_deref(),
                Some("gpt-6.2-sol")
            );
            // The same live catalog feeds a Claude chat through its own entries.
            let mut session = v.connection.sessions[0].clone();
            session.id = "live-claude-models".into();
            session.agent = AgentKind::Claude;
            session.model = Some("claude-opus-5-5".into());
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.chat_state.composer_menu_open = false;
            v.chat_state.composer_options.clear();
            cx.notify();
        });
        window.render_frame(cx);
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        assert_eq!(window.find("composer-model-0").label(), Some("Opus 5.5"));
        assert_eq!(window.find("composer-model-1").label(), Some("Haiku 5.5"));
        assert_eq!(window.find("composer-model-0").checked(), Some(true));
        assert!(window.try_find("composer-model-2").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_chat_on_an_older_opus_shows_the_newest_one_without_an_extra_chip(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.chat_state.harness_models.insert(
                "local".into(),
                [
                    ("claude-opus-5-6", "Opus 5.6"),
                    ("claude-sonnet-5-6", "Sonnet 5.6"),
                ]
                .into_iter()
                .map(|(id, label)| multibot_proto::ModelChoice {
                    agent: AgentKind::Claude,
                    id: id.into(),
                    label: label.into(),
                    is_default: false,
                })
                .collect(),
            );
            v.selection.selected_session = Some(SessionSummary {
                id: "older-opus".into(),
                agent: AgentKind::Claude,
                model: Some("Opus 5.5".into()),
                ..Default::default()
            });
            v.chat_state.composer_menu_open = true;
            cx.notify();
        });
        for picked in [None, Some("opus"), Some("claude-opus-5-5")] {
            view.update(cx, |v, cx| {
                v.update_composer_options(|o| o.model = picked.map(str::to_string), cx)
            });
            window.render_frame(cx);
            assert_eq!(window.find("composer-model-0").label(), Some("Opus 5.6"));
            assert_eq!(window.find("composer-model-0").checked(), Some(true));
            assert!(
                window.try_find("composer-model-2").is_none(),
                "{picked:?} must not add a chip"
            );
            if picked.is_some() {
                assert!(gpui_kit::base::test_support::texts(window).iter().any(|text| {
                    text.path()
                        .contains(&gpui_kit::ElementId::from("composer-options-summary"))
                        && text.text() == "Opus 5.6"
                }));
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_clicking_opus_sends_session_options_immediately(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let session = SessionSummary {
        id: "fable-to-opus".into(),
        agent: AgentKind::Claude,
        model: Some("Fable 5.2".into()),
        source_path: "/home/u/.claude/projects/repo/fable-to-opus.jsonl".into(),
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            v.chat_state.composer_menu_open = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("composer-model-2").checked(), Some(true));
        window.click("composer-model-0", cx);
        window.render_frame(cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::SetSessionOptions {
                session_id,
                agent: AgentKind::Claude,
                source_path: Some(ref path),
                options,
            }) if session_id == "fable-to-opus"
                && path.as_str() == "/home/u/.claude/projects/repo/fable-to-opus.jsonl"
                && options.model.as_deref() == Some("opus")
        ));
    })
    .unwrap();
}
