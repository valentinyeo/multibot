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
