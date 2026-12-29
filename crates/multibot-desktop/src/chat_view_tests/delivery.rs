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
        store.connected_target = Some(DaemonTarget::local(
            "/unused-in-headless-tests".into(),
            &multibot_core::MultibotSettings::default(),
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
            v.stage_dropped_paths(std::slice::from_ref(&path), window, cx);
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

fn delivery_user(id: &str, text: &str) -> ChatMessage {
    ChatMessage {
        id: id.into(),
        role: MessageRole::User,
        text: text.into(),
        ..Default::default()
    }
}

fn delivery_reply(id: &str, text: &str) -> ChatMessage {
    ChatMessage {
        id: id.into(),
        role: MessageRole::Assistant,
        text: text.into(),
        ..Default::default()
    }
}

fn delivery_history(session_id: &str, messages: Vec<ChatMessage>) -> multibot_proto::ServerEvent {
    multibot_proto::ServerEvent::History {
        session_id: session_id.into(),
        messages,
        oldest_offset: None,
        latest_offset: None,
        has_more: false,
        file_size: None,
        file_mtime_ms: None,
        probe_sha256: None,
        todos: vec![],
    }
}

fn message_ids(v: &MultibotView) -> Vec<&str> {
    v.history.messages.iter().map(|m| m.id.as_str()).collect()
}

#[gpui_kit::test]
fn force_sent_cross_session_preview_is_replaced_by_delivered_history(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "force-cross-session".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            let key = v.session_key_for(&session);
            let earlier = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event(delivery_history(&session.id, earlier.clone()), cx);
            let preview = "From Auto Ontology: Auto Ontology how-to (from the Auto Ontology session). It answers plain-English questions over a local snapshot and returns the answer plus...";
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::PromptQueueSnapshot {
                    session_id: session.id.clone(),
                    items: vec![multibot_proto::QueuedPromptSummary {
                        message_id: "q-1000-1".into(),
                        preview: preview.into(),
                        text: None,
                    }],
                },
                cx,
            );
            while rx.try_recv().is_ok() {}
            v.force_send_server_queued_prompt("q-1000-1");
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::ForceSendQueuedPrompt { message_id, .. }) if message_id == "q-1000-1"));
            assert_eq!(message_ids(v), ["u0", "r0", "q-1000-1"]);
            assert_eq!(v.history.messages[2].text, preview);
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);

            let mut transcript = earlier;
            transcript.push(delivery_user("delivered", "[Message from Auto Ontology (1234)]: Auto Ontology how-to (from the Auto Ontology session). It answers plain-English questions over a local snapshot and returns the answer plus citations.\n[Multibot cross-session depth 1/4]"));
            transcript.push(delivery_reply("reply", "Here are the citations."));
            for _ in 0..2 {
                v.handle_daemon_server_event(
                    delivery_history(&session.id, transcript.clone()),
                    cx,
                );
                assert!(v.chat_state.failed_sends.is_empty());
                assert!(!v.history.pending_sent_messages.contains_key(&key));
                assert_eq!(message_ids(v), ["u0", "r0", "delivered", "reply"]);
            }
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(!texts.iter().any(|t| t.text().contains("Not delivered")));
        assert!(window.try_find("retry-send-2").is_none());
        assert!(window.try_find("pending-delivery-2").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn skipped_cross_session_preview_clears_when_full_echo_lands_late(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "late-cross-session".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let mut transcript = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event(delivery_history(&session.id, transcript.clone()), cx);
            v.record_pending_sent_message(
                &host,
                &session,
                "local-msg-1".into(),
                "From Auto Ontology: Please find citations...".into(),
            );
            transcript.push(delivery_user("newer", "Another question"));
            transcript.push(delivery_reply("answer", "Another answer"));
            v.handle_daemon_server_event(delivery_history(&session.id, transcript.clone()), cx);
            assert!(v.chat_state.failed_sends.contains_key("local-msg-1"));
            assert_eq!(message_ids(v), ["u0", "r0", "local-msg-1", "newer", "answer"]);

            transcript.push(delivery_user("echo", "[Message from Auto Ontology (1234)]: Please find citations for the answer.\n[Multibot cross-session depth 1/4]"));
            transcript.push(delivery_reply("reply", "Here are the citations."));
            v.handle_daemon_server_event(delivery_history(&session.id, transcript), cx);
            assert!(v.chat_state.failed_sends.is_empty());
            assert!(v.history.pending_sent_messages.is_empty());
            assert_eq!(message_ids(v), ["u0", "r0", "newer", "answer", "echo", "reply"]);
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(!texts.iter().any(|t| t.text().contains("Not delivered")));
        assert!(window.try_find("retry-send-0").is_none());
    })
    .unwrap();
}

/// Two sends lost in a daemon restart must not drop below the newer turn that did reach the
/// agent. They stay where they were sent, flagged for Retry.
#[gpui_kit::test]
fn skipped_sends_stay_above_newer_local_turn_and_offer_retry(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "skipped-local".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let earlier = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, earlier.clone()),
                false,
                cx,
            );
            v.record_pending_sent_message(&host, &session, "local-msg-1".into(), "A".into());
            v.record_pending_sent_message(&host, &session, "local-msg-2".into(), "B".into());
            v.record_pending_sent_message(
                &host,
                &session,
                "local-msg-3".into(),
                "you are unresponsive!".into(),
            );
            let mut transcript = earlier;
            transcript.push(delivery_user("u3", "you are unresponsive!"));
            transcript.push(delivery_reply("r3", "Sorry, here now."));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript),
                false,
                cx,
            );
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert_eq!(
                message_ids(v),
                ["u0", "r0", "local-msg-1", "local-msg-2", "u3", "r3"]
            );
            for id in ["local-msg-1", "local-msg-2"] {
                let failed = &v.chat_state.failed_sends[id];
                assert!(failed.reason.starts_with("Not delivered"));
                assert_eq!(
                    failed.skipped.as_ref().unwrap().before_message_id,
                    "u3"
                );
            }
            assert!(!v.chat_state.failed_sends.contains_key("local-msg-3"));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("retry-send-2").visible());
        assert!(window.find("retry-send-3").visible());
        view.update(cx, |v, cx| {
            // A refresh keeps them anchored instead of appending them after the reply.
            let session = v.selection.selected_session.clone().unwrap();
            let host = v.active_session_host().to_string();
            let mut transcript = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            transcript.push(delivery_user("u3", "you are unresponsive!"));
            transcript.push(delivery_reply("r3", "Sorry, here now."));
            transcript.push(delivery_reply("r4", "Anything else?"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript),
                false,
                cx,
            );
            assert_eq!(
                message_ids(v),
                ["u0", "r0", "local-msg-1", "local-msg-2", "u3", "r3", "r4"]
            );
        });
    })
    .unwrap();
}

/// The newer turn can come from another device. Once the agent answered it, the older
/// unechoed sends are flagged and stay in order above it.
#[gpui_kit::test]
fn skipped_sends_stay_above_answered_turn_from_another_client(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "skipped-remote".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let earlier = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, earlier.clone()),
                false,
                cx,
            );
            v.record_pending_sent_message(&host, &session, "local-msg-1".into(), "A".into());
            v.record_pending_sent_message(&host, &session, "local-msg-2".into(), "B".into());

            // A newer user turn with no answer yet is not proof: keep both pending.
            let mut transcript = earlier;
            transcript.push(delivery_user("c", "from my phone"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            assert_eq!(v.history.pending_sent_messages[&key].len(), 2);
            assert!(v.chat_state.failed_sends.is_empty());
            assert_eq!(
                message_ids(v),
                ["u0", "r0", "c", "local-msg-1", "local-msg-2"]
            );

            transcript.push(delivery_reply("rc", "Answer to the phone"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript),
                false,
                cx,
            );
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert_eq!(
                message_ids(v),
                ["u0", "r0", "local-msg-1", "local-msg-2", "c", "rc"]
            );
            assert!(
                ["local-msg-1", "local-msg-2"]
                    .iter()
                    .all(|id| v.chat_state.failed_sends[*id].skipped.is_some())
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn queued_and_forcing_sends_survive_a_newer_echo_until_their_own_echo(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;

    for protection in ["mapped-outbox", "shared-outbox", "forcing", "forcing-id"] {
        for append in [false, true] {
            let (handle, view) = open_test_chat_window(cx);
            cx.update_window(handle, |_, _, cx| {
                view.update(cx, |v, cx| {
                    let session = SessionSummary {
                        id: format!("protected-{protection}-{append}"),
                        agent: AgentKind::Antigravity,
                        working: true,
                        ..Default::default()
                    };
                    v.selection.selected_session = Some(session.clone());
                    let host = v.active_session_host().to_string();
                    let key = v.session_key_for(&session);
                    let mut transcript =
                        vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
                    v.handle_daemon_server_event_with_hint(
                        &host,
                        delivery_history(&session.id, transcript.clone()),
                        false,
                        cx,
                    );
                    v.record_pending_sent_message(
                        &host,
                        &session,
                        "local-msg-1".into(),
                        "waiting A".into(),
                    );
                    v.record_pending_sent_message(
                        &host,
                        &session,
                        "local-msg-2".into(),
                        "lost X".into(),
                    );
                    v.record_pending_sent_message(
                        &host,
                        &session,
                        "local-msg-3".into(),
                        "urgent B".into(),
                    );
                    if protection.ends_with("outbox") {
                        let outbox_key = multibot_core::outbox::ChatOutbox::session_key(
                            &host,
                            session.agent,
                            &session.id,
                        );
                        if protection == "mapped-outbox" {
                            let entry = v
                                .outbox
                                .chat_outbox
                                .enqueue(&outbox_key, "waiting A", now_unix_ms())
                                .unwrap();
                            v.outbox
                                .outbox_msg_map
                                .insert("local-msg-1".into(), entry.id);
                        } else {
                            v.outbox
                                .shared_chat_outbox
                                .lock()
                                .unwrap()
                                .outbox
                                .enqueue(&outbox_key, "waiting A", now_unix_ms())
                                .unwrap();
                            assert!(
                                v.outbox.chat_outbox.entries.is_empty(),
                                "shared queue can be newer than this window"
                            );
                        }
                    } else {
                        v.handle_daemon_server_event_with_hint(
                            &host,
                            ServerEvent::PromptStatus {
                                session_id: session.id.clone(),
                                message_id: if protection == "forcing-id" {
                                    "local-msg-1"
                                } else {
                                    "q-server-1"
                                }
                                .into(),
                                status: "forcing".into(),
                                detail: "interrupting active turn".into(),
                                preview: (protection == "forcing").then(|| "waiting A".into()),
                            },
                            false,
                            cx,
                        );
                        v.handle_daemon_server_event_with_hint(
                            &host,
                            ServerEvent::PromptQueueSnapshot {
                                session_id: session.id.clone(),
                                items: vec![],
                            },
                            false,
                            cx,
                        );
                    }
                    let other_key = multibot_core::outbox::ChatOutbox::session_key(
                        &host,
                        session.agent,
                        "another-session",
                    );
                    v.outbox
                        .shared_chat_outbox
                        .lock()
                        .unwrap()
                        .outbox
                        .enqueue(other_key, "lost X", now_unix_ms())
                        .unwrap();
                    let newer = vec![
                        delivery_user("ub", "urgent B"),
                        delivery_reply("rb", "Answer B"),
                    ];
                    transcript.extend(newer.clone());
                    let event = if append {
                        ServerEvent::HistoryAppend {
                            session_id: session.id.clone(),
                            messages: newer,
                            latest_offset: None,
                            working: Some(true),
                            todos: vec![],
                            probe_sha256: None,
                        }
                    } else {
                        delivery_history(&session.id, transcript.clone())
                    };
                    v.handle_daemon_server_event_with_hint(&host, event, false, cx);
                    assert!(
                        !v.chat_state.failed_sends.contains_key("local-msg-1"),
                        "{protection}"
                    );
                    assert_eq!(v.history.pending_sent_messages[&key].len(), 1);
                    assert_eq!(
                        v.history.pending_sent_messages[&key][0].message.id,
                        "local-msg-1"
                    );
                    assert!(
                        v.chat_state.failed_sends["local-msg-2"]
                            .reason
                            .starts_with("Not delivered")
                    );
                    assert!(!v.chat_state.failed_sends.contains_key("local-msg-3"));
                    assert!(
                        v.history.messages.iter().any(|m| m.id == "local-msg-1"),
                        "forcing sends must remain visible"
                    );

                    // The queue has dispatched A; its own echo reconciles the pending bubble.
                    v.outbox
                        .shared_chat_outbox
                        .lock()
                        .unwrap()
                        .outbox
                        .entries
                        .clear();
                    v.outbox.chat_outbox.entries.clear();
                    v.outbox.outbox_msg_map.clear();
                    transcript.push(delivery_user("ua", "waiting A"));
                    v.handle_daemon_server_event_with_hint(
                        &host,
                        delivery_history(&session.id, transcript),
                        false,
                        cx,
                    );
                    assert!(!v.history.pending_sent_messages.contains_key(&key));
                    assert!(!v.chat_state.forcing_prompts.contains_key(&key));
                    assert!(!v.chat_state.failed_sends.contains_key("local-msg-1"));
                    assert_eq!(
                        v.history
                            .messages
                            .iter()
                            .filter(|m| m.text == "waiting A")
                            .count(),
                        1
                    );
                });
            })
            .unwrap();
        }
    }
}

/// In-order delivery never flags anything, including a second send still in flight while the
/// first one is already echoed and answered.
#[gpui_kit::test]
fn in_order_delivery_has_no_false_skipped_sends(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "in-order".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let mut transcript = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            v.record_pending_sent_message(&host, &session, "local-msg-1".into(), "A".into());
            v.record_pending_sent_message(&host, &session, "local-msg-2".into(), "B".into());
            transcript.push(delivery_user("ua", "A"));
            transcript.push(delivery_reply("ra", "Answer A"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            assert!(v.chat_state.failed_sends.is_empty());
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);
            assert_eq!(message_ids(v), ["u0", "r0", "ua", "ra", "local-msg-2"]);

            transcript.push(delivery_user("ub", "B"));
            transcript.push(delivery_reply("rb", "Answer B"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript),
                false,
                cx,
            );
            assert!(v.chat_state.failed_sends.is_empty());
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert_eq!(message_ids(v), ["u0", "r0", "ua", "ra", "ub", "rb"]);
        });
    })
    .unwrap();
}

/// An interrupt can let a newer prompt overtake a queued one on purpose. When the older one
/// is echoed after all, its Retry flag clears on its own so it is never sent twice.
#[gpui_kit::test]
fn skipped_send_clears_when_its_echo_lands_late(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "late-echo".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let mut transcript = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            v.record_pending_sent_message(&host, &session, "local-msg-1".into(), "A".into());
            v.record_pending_sent_message(&host, &session, "local-msg-2".into(), "B".into());
            transcript.push(delivery_user("ub", "B"));
            transcript.push(delivery_reply("rb", "Answer B"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            assert!(v.chat_state.failed_sends.contains_key("local-msg-1"));
            assert_eq!(message_ids(v), ["u0", "r0", "local-msg-1", "ub", "rb"]);

            transcript.push(delivery_user("ua", "A"));
            transcript.push(delivery_reply("ra", "Answer A"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript),
                false,
                cx,
            );
            assert!(v.chat_state.failed_sends.is_empty());
            assert_eq!(message_ids(v), ["u0", "r0", "ub", "rb", "ua", "ra"]);
        });
    })
    .unwrap();
}

/// MBRU-481: a quoted reply whose slash command was hoisted above the quote
/// echoes back quote-first. The pending send must reconcile without a duplicate
/// bubble or a false "Not delivered" badge.
#[gpui_kit::test]
fn hoisted_slash_quoted_reply_echo_consumes_pending_without_failed_send(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "slash-quote".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let mut transcript = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            let quoted = "The ticket is INBO-509 | All ads: pick ads and compare them side by side.";
            let sent = compose_quoted_reply(
                Some(quoted),
                "/pstack:poteto-mode\nshow me a wireframe for this",
            );
            assert_eq!(
                sent,
                "/pstack:poteto-mode\n> The ticket is INBO-509 | All ads: pick ads and compare them side by side.\n\nshow me a wireframe for this"
            );
            v.record_pending_sent_message(&host, &session, "local-quote".into(), sent);
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);

            let echo = "> The ticket is INBO-509 | All ads: pick ads and compare them side by side.\n\n/pstack:poteto-mode show me a wireframe for this";
            transcript.push(delivery_user("echo", echo));
            transcript.push(delivery_reply("reply", "Here is the wireframe."));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert!(v.chat_state.failed_sends.is_empty());
            assert_eq!(
                v.history
                    .messages
                    .iter()
                    .filter(|m| m.text.contains("show me a wireframe for this"))
                    .count(),
                1,
                "echo must replace the optimistic bubble with no duplicate"
            );
            assert_eq!(message_ids(v), ["u0", "r0", "echo", "reply"]);

            transcript.push(delivery_user("next", "newer message"));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript),
                false,
                cx,
            );
            assert!(v.chat_state.failed_sends.is_empty());
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert_eq!(message_ids(v), ["u0", "r0", "echo", "reply", "next"]);
        });
    })
    .unwrap();
}

/// MBRU-517: Antigravity collapses leading `/skill` commands and a following
/// quote onto one line. The delivered echo must confirm the pending send without
/// a duplicate bubble, and the bubble must render the quote as a blockquote.
#[gpui_kit::test]
fn collapsed_slash_quote_echo_confirms_delivery_and_renders_blockquote(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "slash-quote-collapsed".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            };
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            let mut transcript = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript.clone()),
                false,
                cx,
            );
            let quote = "How to enforce it: Add a Vstack Stop hook blocking any reply or ticket that suggests paid minutes or higher limits, backed by a settled decision.";
            let sent = format!("/poteto-mode /correct\n\n> {quote}\n\nhow would lauren tan do this?");
            v.record_pending_sent_message(
                &host,
                &session,
                "local-collapsed".into(),
                sent,
            );
            assert_eq!(v.history.pending_sent_messages[&key].len(), 1);

            let echo = format!("/poteto-mode /correct > {quote}\n\nhow would lauren tan do this?");
            transcript.push(delivery_user("echo", &echo));
            transcript.push(delivery_reply("reply", "Ask her directly."));
            v.handle_daemon_server_event_with_hint(
                &host,
                delivery_history(&session.id, transcript),
                false,
                cx,
            );
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert!(v.chat_state.failed_sends.is_empty());
            assert_eq!(
                v.history
                    .messages
                    .iter()
                    .filter(|m| m.text.contains("how would lauren tan do this?"))
                    .count(),
                1,
                "collapsed echo must replace the optimistic bubble with no duplicate"
            );
            assert_eq!(message_ids(v), ["u0", "r0", "echo", "reply"]);
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let rendered = texts
            .iter()
            .map(|t| t.text())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!texts.iter().any(|t| t.text().contains("Not delivered")));
        assert!(
            !rendered.contains("/poteto-mode /correct >"),
            "collapsed slash quote must render as a blockquote, got: {rendered}"
        );
        assert!(rendered.contains("How to enforce it:"));
        assert!(rendered.contains("how would lauren tan do this?"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn plugin_prefixed_slash_echo_replaces_optimistic_bubble(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    for via_append in [true, false] {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                let session = SessionSummary {
                    id: format!("slash-plugin-prefix-{via_append}"),
                    agent: AgentKind::Claude,
                    ..Default::default()
                };
                v.connection.sessions = vec![session.clone()];
                v.selection.selected_session = Some(session.clone());
                let host = v.active_session_host().to_string();
                let key = v.session_key_for(&session);
                let mut transcript = vec![delivery_user("u0", "start"), delivery_reply("r0", "ok")];
                v.handle_daemon_server_event_with_hint(
                    &host,
                    delivery_history(&session.id, transcript.clone()),
                    false,
                    cx,
                );
                v.record_pending_sent_message(
                    &host,
                    &session,
                    "local-plugin-prefix".into(),
                    "/poteto-mode https://screencast2.com/GMgsJ.png fix active card border".into(),
                );
                assert_eq!(v.history.pending_sent_messages[&key].len(), 1);

                let echoed = vec![
                    delivery_user(
                        "echo",
                        "/pstack:poteto-mode https://screencast2.com/GMgsJ.png fix active card border",
                    ),
                    delivery_reply("reply", "Fixed."),
                ];
                let event = if via_append {
                    multibot_proto::ServerEvent::HistoryAppend {
                        session_id: session.id.clone(),
                        messages: echoed,
                        latest_offset: None,
                        working: Some(true),
                        todos: vec![],
                        probe_sha256: None,
                    }
                } else {
                    transcript.extend(echoed);
                    delivery_history(&session.id, transcript)
                };
                v.handle_daemon_server_event_with_hint(&host, event, false, cx);
                assert!(!v.history.pending_sent_messages.contains_key(&key));
                assert!(v.chat_state.failed_sends.is_empty());
                assert_eq!(message_ids(v), ["u0", "r0", "echo", "reply"]);
                cx.notify();
            });
            window.render_frame(cx);
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(!texts.iter().any(|t| t.text().contains("Not delivered")));
        })
        .unwrap();
    }
}
