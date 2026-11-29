use super::*;

#[gpui_kit::test]
fn composer_enter_sends_text_and_staged_attachment_on_local_session(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let path = std::env::temp_dir().join(format!("multibot-local-send-{}.log", now_unix_ms()));
    std::fs::write(&path, b"local attachment").unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.host_connections.clear();
        store.connected_target = Some(DaemonTarget::LocalBinary(
            "/unused-in-headless-tests".into(),
        ));
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "local-text-attachment".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            v.connection.daemon_tx = Some(tx);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Please inspect this file", window, cx);
                input.focus(window, cx);
            });
            v.stage_dropped_paths(&[path.clone()], window, cx);
        });
        window.render_frame(cx);
        window.press("enter", cx);
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|request| match request {
                ClientRequest::SendPrompt {
                    session_id, text, ..
                } => Some((session_id, text)),
                _ => None,
            })
            .collect();
        assert_eq!(sent.len(), 1);
        let (session_id, text) = &sent[0];
        assert_eq!(session_id, "local-text-attachment");
        assert!(text.contains("Please inspect this file"));
        assert!(text.contains(&path.display().to_string()));
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[gpui_kit::test]
fn pending_delivery_stays_calm_until_server_echo(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "delivery".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            };
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            v.record_pending_sent_message(&host, &session, "local".into(), "hello".into());
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(11));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::History {
                    session_id: "delivery".into(),
                    messages: vec![],
                    oldest_offset: None,
                    latest_offset: None,
                    has_more: false,
                    file_size: None,
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                },
                cx,
            );
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == "Thinking"));
        assert!(!texts.iter().any(|t| matches!(
            t.text(),
            "Sending…"
                | "Waiting for current turn…"
                | "Not received yet · Resend"
                | "Sending to agent…"
                | "Waiting for agent to receive…"
        )));
        assert!(window.find("msg-bubble-0").visible());
        view.update(cx, |v, cx| {
            let session = v.selection.selected_session.clone().unwrap();
            let key = v.session_key_for(&session);
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);
            assert_eq!(v.history.messages.len(), 1);
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::HistoryAppend {
                    session_id: session.id,
                    messages: vec![ChatMessage {
                        id: "echo".into(),
                        role: MessageRole::User,
                        text: "hello".into(),
                        ..Default::default()
                    }],
                    latest_offset: None,
                    working: Some(true),
                    todos: vec![],
                    probe_sha256: None,
                },
                cx,
            );
            assert!(v.history.pending_sent_messages.is_empty());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("pending-delivery-0").is_none());
    })
    .unwrap();
}

#[test]
fn pending_delivery_confirmed_turn_distinguishes_idle_drops_tools_and_final_replies() {
    assert!(!confirmed_turn_is_active(&[], true));
    let mut messages = vec![ChatMessage {
        id: "confirmed".into(),
        role: MessageRole::User,
        text: "First prompt".into(),
        ..Default::default()
    }];
    assert!(!confirmed_turn_is_active(&messages, false));
    assert!(confirmed_turn_is_active(&messages, true));
    messages.push(ChatMessage {
        role: MessageRole::Assistant,
        blocks: vec![activity_tool("thinking", "", "", ToolStatus::Running)],
        ..Default::default()
    });
    assert!(confirmed_turn_is_active(&messages, false));
    messages.push(ChatMessage {
        role: MessageRole::Assistant,
        text: "Finished".into(),
        ..Default::default()
    });
    assert!(!confirmed_turn_is_active(&messages, true));
}

#[gpui_kit::test]
fn pending_delivery_awaiting_confirmed_turn_queues_despite_stale_idle_session(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "awaiting-queue".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            };
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            v.begin_awaiting_reply(&key, &host, &session, "first", "First prompt", &[]);
            v.history.messages = vec![ChatMessage {
                id: "confirmed".into(),
                role: MessageRole::User,
                text: "First prompt".into(),
                ..Default::default()
            }];
            for text in ["Second prompt", "Third prompt", "Fourth prompt"] {
                v.send_or_queue_prompt(&session, text.into(), text.into());
            }
            assert_eq!(v.outbox.chat_outbox.entries.len(), 3);
            for _ in 0..3 {
                v.handle_bridge_event(crate::state::UiBridgeEvent::Server(multibot_proto::ServerEvent::Sessions {
                    sessions: vec![session.clone()],
                }), cx);
            }
            assert_eq!(v.outbox.chat_outbox.entries.len(), 3);
            assert_eq!(v.flush_outbox_for_current_host(), 0);
            assert!(rx.try_recv().is_err());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("queued-messages-bar").visible());
        view.update(cx, |v, cx| {
            let session = v.selection.selected_session.clone().unwrap();
            let key = v.session_key_for(&session);
            let reply = ChatMessage {
                id: "reply".into(),
                role: MessageRole::Assistant,
                text: "Finished".into(),
                ..Default::default()
            };
            v.observe_turn_history(&key, std::slice::from_ref(&reply), Some(false));
            v.history.messages.push(reply);
            assert_eq!(v.flush_outbox_for_current_host(), 1);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "Second prompt"));
            assert_eq!(v.outbox.chat_outbox.entries.len(), 2);
            let mut working_session = session.clone();
            working_session.working = true;
            v.handle_bridge_event(crate::state::UiBridgeEvent::Server(multibot_proto::ServerEvent::SessionUpdated {
                session: working_session,
            }), cx);
            for _ in 0..3 {
                v.handle_bridge_event(crate::state::UiBridgeEvent::Server(multibot_proto::ServerEvent::Sessions {
                    sessions: vec![session.clone()],
                }), cx);
            }
            assert_eq!(v.outbox.chat_outbox.entries.len(), 2);
            assert!(rx.try_recv().is_err());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("queued-messages-bar").visible());
    }).unwrap();
}

#[gpui_kit::test]
fn pending_delivery_hard_failure_keeps_red_retry_strip(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "hard-failure".into(),
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            v.record_pending_sent_message(&host, &session, "failed".into(), "hello".into());
            v.record_send_failure("failed".into(), "hello".into(), "offline".into(), cx);
        });
        window.render_frame(cx);
        assert!(window.find("msg-bubble-0").visible());
        assert!(window.find("retry-send-0").visible());
        assert!(window.try_find("pending-delivery-0").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pending_delivery_tail_shift_clears_ketchup_ghost(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "delivery-tail-shift".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let user = |id: &str, text: &str| ChatMessage {
                id: id.into(),
                role: MessageRole::User,
                text: text.into(),
                ..Default::default()
            };
            v.history.messages = (1..=5)
                .map(|i| user(&format!("u{i}"), "older prompt"))
                .collect();
            v.record_pending_sent_message(
                &host,
                &session,
                "local-ketchup".into(),
                "/ketchup".into(),
            );
            v.handle_daemon_server_event_with_hint(
                &host,
                multibot_proto::ServerEvent::History {
                    session_id: session.id,
                    messages: vec![
                        user("u4", "older prompt"),
                        user("u5", "older prompt"),
                        user("u6", "/ketchup"),
                        ChatMessage {
                            id: "a6".into(),
                            role: MessageRole::Assistant,
                            text: "reply".into(),
                            ..Default::default()
                        },
                        user("u7", "updated"),
                    ],
                    oldest_offset: Some(100),
                    latest_offset: Some(200),
                    has_more: true,
                    file_size: Some(200),
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                },
                false,
                cx,
            );
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert_eq!(
                v.history
                    .messages
                    .iter()
                    .filter(|m| m.text == "/ketchup")
                    .count(),
                1
            );
            assert_eq!(v.history.messages.last().unwrap().id, "u7");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn pending_delivery_identical_sends_survive_refresh_tail_shift_and_older_page(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "delivery-identical".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let user = |id: &str, text: &str| ChatMessage {
                id: id.into(),
                role: MessageRole::User,
                text: text.into(),
                ..Default::default()
            };
            let history = |messages, oldest, latest| multibot_proto::ServerEvent::History {
                session_id: session.id.clone(),
                messages,
                oldest_offset: Some(oldest),
                latest_offset: Some(latest),
                has_more: true,
                file_size: Some(400),
                file_mtime_ms: None,
                probe_sha256: None,
                todos: vec![],
            };
            v.handle_daemon_server_event_with_hint(
                &host,
                history(vec![user("u0", "original")], 100, 200),
                false,
                cx,
            );
            for id in ["local-1", "local-2"] {
                v.record_pending_sent_message(&host, &session, id.into(), "again".into());
            }
            let first_echo = vec![user("u0", "original"), user("u1", "again")];
            for _ in 0..2 {
                v.handle_daemon_server_event_with_hint(
                    &host,
                    history(first_echo.clone(), 100, 200),
                    false,
                    cx,
                );
                assert_eq!(v.history.pending_sent_messages[&key].len(), 1);
                assert_eq!(
                    v.history.pending_sent_messages[&key][0].message.id,
                    "local-2"
                );
                assert_eq!(
                    v.history
                        .messages
                        .iter()
                        .filter(|m| m.text == "again")
                        .count(),
                    2
                );
            }
            v.history.chat_cache.put(
                multibot_core::cache::CacheKey::new(&host, session.agent, &session.id),
                multibot_core::cache::CachedSession {
                    messages: first_echo,
                    oldest_offset: 100,
                    consumed_offset: 200,
                    file_size: 400,
                    has_more: true,
                    ..Default::default()
                },
            );
            v.handle_daemon_server_event_with_hint(
                &host,
                history(vec![user("older-again", "again")], 0, 100),
                true,
                cx,
            );
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);
            v.handle_daemon_server_event_with_hint(
                &host,
                history(
                    vec![
                        user("older-again", "again"),
                        user("u0", "original"),
                        user("u1", "again"),
                    ],
                    0,
                    200,
                ),
                false,
                cx,
            );
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);
            v.handle_daemon_server_event_with_hint(
                &host,
                history(vec![user("u1", "again"), user("u2", "again")], 200, 400),
                false,
                cx,
            );
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert_eq!(
                v.history
                    .messages
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["u1", "u2"]
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn delivery_escape_before_working_releases_dispatch_for_next_send(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "escape-delivery".into(), agent: AgentKind::Claude, ..Default::default()
            };
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            v.send_or_queue_prompt(&session, "first".into(), "first".into());
            v.selection.selected_session.as_mut().unwrap().working = false;
            v.focus_chat_panel(window, cx);
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        window.press("escape", cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::InterruptSession { session_id, .. }) if session_id == "escape-delivery"));
        view.update(cx, |v, _| {
            let session = v.selection.selected_session.clone().unwrap();
            assert!(!v.is_active_chat_replying());
            v.send_or_queue_prompt(&session, "next".into(), "next".into());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "next"));
            assert!(v.outbox.chat_outbox.entries.is_empty());
        });
    }).unwrap();
}
