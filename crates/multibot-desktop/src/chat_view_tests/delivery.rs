use super::*;

#[gpui_kit::test]
fn pending_delivery_shows_resend_until_server_echo(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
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
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(texts.iter().any(|t| t.text() == "Sending…"));
        assert!(texts.iter().any(|t| t.text() == "Sending to agent…"));
        view.update(cx, |v, cx| {
            let key = v.session_key_for(v.selection.selected_session.as_ref().unwrap());
            v.history.pending_sent_messages.get_mut(&key).unwrap()[0].sent_at_ms =
                now_unix_ms() - 10_001;
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(
            texts
                .iter()
                .any(|t| t.text() == "Not received yet · Resend")
        );
        assert!(
            texts
                .iter()
                .any(|t| t.text() == "Waiting for agent to receive…")
        );
        window.click("pending-delivery-0", cx);
        window.render_frame(cx);
        assert!(
            matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { text, .. }) if text == "hello")
        );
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
            v.send_or_queue_prompt(&session, "second".into(), "Second prompt".into());
            assert_eq!(v.outbox.chat_outbox.entries.len(), 1);
            assert_eq!(v.flush_outbox_for_current_host(), 0);
            assert!(rx.try_recv().is_err());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("queued-messages-bar").visible());
        view.update(cx, |v, _| {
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
        });
    }).unwrap();
}
