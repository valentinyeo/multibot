use super::*;

#[gpui_kit::test]
fn multi_host_sessions_merge_with_real_host_keys_and_workspace_metadata(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (_rx_a, _shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (_rx_b, _shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    let a = make_session("shared-session-id", AgentKind::Claude, "A", false);
    let mut b = a.clone();
    b.title = "B".into();
    b.updated_at_ms += 1;
    let key_a = canonical_session_key("host-a", a.agent, &a.id);
    let key_b = canonical_session_key("host-b", b.agent, &b.id);
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        let workspace_a = store.workspace_store.create_workspace("A", None).unwrap();
        let workspace_b = store.workspace_store.create_workspace("B", None).unwrap();
        store
            .workspace_store
            .assign_session_workspace(&key_a, &workspace_a.id);
        store
            .workspace_store
            .assign_session_workspace(&key_b, &workspace_b.id);
        for (host, session) in [("host-a", a.clone()), ("host-b", b.clone())] {
            assert!(MultibotView::apply_host_bridge_event_to_app(
                host,
                1,
                UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![session]
                }),
                &rt,
                cx
            ));
        }
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.connection_status, "2/2 hosts · 2 sessions");
        assert_eq!(
            store.host_sessions,
            vec![("host-b".into(), b.clone()), ("host-a".into(), a.clone())]
        );
        assert_eq!(store.sessions, vec![b, a]);
        assert_eq!(
            store.workspace_store.session_meta[&key_a]
                .workspace_id
                .as_deref(),
            Some(workspace_a.id.as_str())
        );
        assert_eq!(
            store.workspace_store.session_meta[&key_b]
                .workspace_id
                .as_deref(),
            Some(workspace_b.id.as_str())
        );
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            let inputs = v.session_inputs();
            assert_eq!(
                inputs.iter().map(|s| s.host).collect::<Vec<_>>(),
                vec!["host-b", "host-a"]
            );
            assert_eq!(
                inputs.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
                vec![key_b.as_str(), key_a.as_str()]
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn visiting_working_done_chat_and_leaving_ignores_tool_updates(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (_rx, _shutdown) = cx.update(|cx| install_test_host(cx, "host-a"));
    let mut session = make_session("working", AgentKind::Claude, "Working", true);
    session.needs_attention = true;
    session.last_assistant_id = Some("reply-1".into());
    session.last_assistant_ms = Some(session.updated_at_ms);
    let other = make_session("other", AgentKind::Claude, "Other", false);
    let key = canonical_session_key("host-a", session.agent, &session.id);
    cx.update(|cx| {
        assert!(MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![session.clone(), other.clone()],
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.open_session_on_host("host-a".into(), session.clone(), false, cx);
            assert!(
                !v.sidebar_state
                    .workspace_store
                    .is_session_unread(&key, &session)
            );
            v.sidebar_state.workspace_store.archive_to_waiting_session(
                &key,
                now_unix_ms(),
                &session,
            );
            v.sync_workspace_to_shared(cx);
        });
    })
    .unwrap();

    for leave_chat in [false, true] {
        cx.update_window(handle, |_, _, cx| {
            view.update(cx, |v, cx| {
                v.open_session_on_host(
                    "host-a".into(),
                    if leave_chat {
                        other.clone()
                    } else {
                        session.clone()
                    },
                    false,
                    cx,
                );
            });
        })
        .unwrap();
        session.updated_at_ms += 2000;
        cx.update(|cx| {
            assert!(MultibotView::apply_host_bridge_event_to_app(
                "host-a",
                1,
                UiBridgeEvent::Server(ServerEvent::SessionUpdated {
                    session: session.clone()
                }),
                &rt,
                cx,
            ));
        });
        cx.run_until_parked();
        cx.update_window(handle, |_, _, cx| {
            view.update(cx, |v, cx| {
                v.sync_from_shared_store(cx);
                for store in [
                    &v.sidebar_state.workspace_store,
                    &cx.global::<SharedAppStore>().workspace_store,
                ] {
                    assert!(!store.is_session_unread(&key, &session));
                    assert_eq!(
                        store.session_lifecycle(&key, &session, now_unix_ms()),
                        SessionLifecycle::Done
                    );
                }
            });
        })
        .unwrap();
    }

    session.last_assistant_id = Some("reply-2".into());
    session.last_assistant_ms = Some(session.updated_at_ms + 1);
    cx.update(|cx| {
        assert!(MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::SessionUpdated {
                session: session.clone()
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            let store = &v.sidebar_state.workspace_store;
            assert!(store.is_session_unread(&key, &session));
            assert_eq!(
                store.session_lifecycle(&key, &session, now_unix_ms()),
                SessionLifecycle::Active
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_host_chat_routes_identical_session_ids_and_rejects_other_host_history(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (mut rx_a, _shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (mut rx_b, _shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    let session = make_session("same-session", AgentKind::Claude, "Same", false);
    cx.update(|cx| {
        for host in ["host-a", "host-b"] {
            MultibotView::apply_host_bridge_event_to_app(
                host,
                1,
                UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![session.clone()],
                }),
                &rt,
                cx,
            );
        }
    });
    cx.run_until_parked();
    while rx_a.try_recv().is_ok() {}
    while rx_b.try_recv().is_ok() {}
    for host in ["host-a", "host-b"] {
        cx.update_window(handle, |_, _, cx| {
            view.update(cx, |v, cx| {
                let key = canonical_session_key(host, session.agent, &session.id);
                v.open_session_key_with_tracking(&key, false, cx);
                assert_eq!(v.selection.selected_session_host.as_deref(), Some(host));
                assert_eq!(
                    v.history.active_switch_token.as_ref().unwrap().key.host,
                    host
                );
                v.send_or_queue_prompt(&session, "msg".into(), "hello".into());
                assert!(v.interrupt_active_session(cx));
            });
        })
        .unwrap();
        let (rx, other) = if host == "host-a" {
            (&mut rx_a, &mut rx_b)
        } else {
            (&mut rx_b, &mut rx_a)
        };
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientRequest::WatchSession { .. }
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientRequest::ListCommands { .. }
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientRequest::ReadHistory { .. }
        ));
        assert!(
            matches!(rx.try_recv().unwrap(), ClientRequest::SendPrompt { text, .. } if text == "hello")
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientRequest::InterruptSession { .. }
        ));
        if host == "host-a" {
            assert!(other.try_recv().is_err());
        } else {
            assert!(matches!(
                other.try_recv().unwrap(),
                ClientRequest::UnwatchSession { session_id: Some(ref id) } if id == "same-session"
            ));
        }
    }
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let message = ChatMessage {
                id: "keep-b".into(),
                role: MessageRole::Assistant,
                text: "B".into(),
                ..Default::default()
            };
            v.history.messages = vec![message.clone()];
            v.handle_daemon_server_event_with_hint(
                "host-a",
                ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: Vec::new(),
                    todos: Vec::new(),
                    oldest_offset: None,
                    latest_offset: None,
                    has_more: false,
                    file_size: None,
                    file_mtime_ms: None,
                    probe_sha256: None,
                },
                false,
                cx,
            );
            assert_eq!(v.history.messages, vec![message]);
            MultibotView::disconnect_host_on_app("host-b", cx);
            v.sync_from_shared_store(cx);
            v.send_or_queue_prompt(&session, "offline".into(), "only for B".into());
            assert!(
                v.outbox.chat_outbox.entries.iter().any(|e| e.session_key
                    == ChatOutbox::session_key("host-b", session.agent, &session.id))
            );
            assert_eq!(v.flush_outbox_for_host("host-a"), 0);
            assert!(rx_a.try_recv().is_err());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_host_composer_options_follow_prompt_queue_and_spawn(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (mut rx_a, _shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (mut rx_b, _shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    let session = make_session("same-session", AgentKind::Claude, "Same", false);
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        for host in ["host-a", "host-b"] {
            store.host_connections.get_mut(host).unwrap().sessions = vec![session.clone()];
        }
        store.rebuild_merged_sessions();
        store.bump_revision();
    });
    let options_a = multibot_proto::SessionOptions {
        model: Some("opus".into()),
        effort: Some(multibot_proto::EffortLevel::High),
        permission: Some(multibot_proto::PermissionLevel::Auto),
    };
    let options_b = multibot_proto::SessionOptions {
        model: Some("sonnet".into()),
        effort: Some(multibot_proto::EffortLevel::Low),
        permission: Some(multibot_proto::PermissionLevel::Ask),
    };
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.selection.selected_session = Some(session.clone());
            for (host, options) in [("host-a", &options_a), ("host-b", &options_b)] {
                let (rx, other) = if host == "host-a" {
                    (&mut rx_a, &mut rx_b)
                } else {
                    (&mut rx_b, &mut rx_a)
                };
                v.selection.selected_session_host = Some(host.into());
                let key = canonical_session_key(host, session.agent, &session.id);
                v.chat_state.composer_options.insert(key, options.clone());
                v.send_or_queue_prompt(&session, "send".into(), "hello".into());
                assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { options: Some(ref o), .. }) if o == options));
                assert!(v.steer_active_session("steer".into(), cx));
                assert!(matches!(rx.try_recv(), Ok(ClientRequest::SteerSession { options: Some(ref o), .. }) if o == options));
                assert!(v.spawn_new_session(session.agent, ".".into(), None, None, cx));
                assert!(matches!(rx.try_recv(), Ok(ClientRequest::SpawnSession { options: Some(ref o), .. }) if o == options));
                assert!(other.try_recv().is_err());
            }
            v.send_or_queue_prompt_on_host("host-a", &session, "delayed".into(), "uploaded".into());
            assert!(rx_a.try_recv().is_err());
            assert_eq!(v.outbox.chat_outbox.entries.last().unwrap().options.as_ref(), Some(&options_a));
            for working in [true, false] {
                let mut updated = session.clone();
                updated.working = working;
                let event = ServerEvent::SessionUpdated { session: updated };
                MultibotView::apply_host_bridge_event_to_app("host-a", 1,
                    UiBridgeEvent::Server(event.clone()), &v.runtime, cx);
                v.handle_daemon_server_event_with_hint("host-a", event, false, cx);
            }
            let event = ServerEvent::HistoryAppend {
                session_id: session.id.clone(), messages: vec![], latest_offset: None,
                working: Some(false), todos: vec![], probe_sha256: None,
            };
            MultibotView::apply_host_bridge_event_to_app("host-a", 1,
                UiBridgeEvent::Server(event.clone()), &v.runtime, cx);
            v.handle_daemon_server_event_with_hint("host-a", event, false, cx);
            assert!(matches!(rx_a.try_recv(), Ok(ClientRequest::SendPrompt { options: Some(ref o), .. }) if o == &options_a));
            assert!(rx_b.try_recv().is_err());

            v.selection.selected_session_host = Some("host-a".into());
            let spawned = make_session("spawned", session.agent, "New", false);
            v.handle_daemon_server_event_with_hint(
                "host-a",
                ServerEvent::SessionSpawned { session: spawned.clone() },
                false,
                cx,
            );
            assert_eq!(v.selection.pending_spawn_host.as_deref(), Some("host-b"));
            assert_eq!(v.chat_state.pending_spawn_options, Some(options_b.clone()));
            v.handle_daemon_server_event_with_hint(
                "host-b",
                ServerEvent::SessionSpawned { session: spawned.clone() },
                false,
                cx,
            );
            assert_eq!(v.selection.selected_session_host.as_deref(), Some("host-b"));
            assert_eq!(v.composer_options_for(&spawned), Some(options_b.clone()));
            assert!(!v.chat_state.composer_options.contains_key(
                &canonical_session_key("host-a", spawned.agent, &spawned.id)
            ));
            assert!(v.chat_state.pending_spawn_options.is_none());
            assert!(v.selection.pending_spawn_host.is_none());
            while rx_b.try_recv().is_ok() {}

            MultibotView::disconnect_host_on_app("host-b", cx);
            v.sync_from_shared_store(cx);
            v.send_or_queue_prompt(&spawned, "offline".into(), "queued".into());
            assert_eq!(v.outbox.chat_outbox.entries.last().unwrap().options, Some(options_b));
            assert_eq!(v.flush_outbox_for_host("host-a"), 0);
            assert!(rx_a.try_recv().is_err());
        });
    }).unwrap();
}

#[gpui_kit::test]
fn multi_host_disconnect_preserves_other_host_and_rejects_stale_events(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (_rx_a, mut shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (_rx_b, mut shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    cx.update(|cx| {
        for host in ["host-a", "host-b"] {
            MultibotView::apply_host_bridge_event_to_app(
                host,
                1,
                UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![make_session("same", AgentKind::Claude, host, false)],
                }),
                &rt,
                cx,
            );
        }
        MultibotView::disconnect_host_on_app("host-a", cx);
        assert!(!MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: Vec::new()
            }),
            &rt,
            cx
        ));
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.connection_status, "1/2 hosts · 1 sessions");
        assert_eq!(store.host_sessions.len(), 1);
        assert_eq!(store.host_sessions[0].0, "host-b");
        assert!(store.host_connections["host-a"].manually_disconnected);
        assert!(store.host_connections["host-b"].connected);
        assert!(store.host_connections["host-b"].daemon_tx.is_some());
    });
    assert!(matches!(
        shutdown_a.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(matches!(
        shutdown_b.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
}

#[gpui_kit::test]
fn multi_host_connect_and_reconnect_replace_only_the_requested_host(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (_rx_a, mut shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (_rx_b, mut shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    cx.update(|cx| {
        let generation = MultibotView::connect_host_on_app(
            rt.clone(),
            "host-b".into(),
            DaemonTarget::local("/unused-in-headless-tests".into(), &MultibotSettings::default()),
            false,
            cx,
        );
        assert_eq!(generation, 2);
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_connections["host-a"].connection_gen, 1);
        assert!(store.host_connections["host-a"].connected);
        assert!(store.host_connections["host-a"].daemon_tx.is_some());
        assert_eq!(store.connection_status, "1/2 hosts · 0 sessions");
        assert!(!MultibotView::apply_host_bridge_event_to_app(
            "host-b",
            1,
            UiBridgeEvent::Disconnected("stale".into()),
            &rt,
            cx
        ));
        let generation = MultibotView::connect_host_on_app(
            rt.clone(),
            "host-b".into(),
            DaemonTarget::local("/unused-in-headless-tests".into(), &MultibotSettings::default()),
            false,
            cx,
        );
        assert_eq!(generation, 3);
        assert_eq!(
            cx.global::<SharedAppStore>().host_connections["host-a"].connection_gen,
            1
        );
    });
    assert!(matches!(
        shutdown_a.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        shutdown_b.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
}

#[gpui_kit::test]
fn multi_host_connections_live_until_last_window_closes(cx: &mut TestAppContext) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);
    let (_rx_a, mut shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (_rx_b, mut shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    drop(view1);
    cx.update_window(handle1, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.window_count, 1);
        assert_eq!(store.host_connections.len(), 2);
        assert!(
            store
                .host_connections
                .values()
                .all(|h| h.connected && h.daemon_tx.is_some())
        );
    });
    assert!(matches!(
        shutdown_a.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        shutdown_b.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    drop(view2);
    cx.update_window(handle2, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.window_count, 0);
        assert!(store.host_connections.is_empty());
        assert!(store.host_sessions.is_empty());
        assert!(store.daemon_tx.is_none());
    });
    assert!(matches!(
        shutdown_a.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(matches!(
        shutdown_b.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
}

#[gpui_kit::test]
fn permission_host_events_stay_resolved_when_windows_lag(cx: &mut TestAppContext) {
    use multibot_proto::PermissionPrompt;
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (_rx_a, _shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (_rx_b, _shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    let session = make_session("approval", AgentKind::Claude, "Approval", false);
    cx.update(|cx| {
        for host in ["host-a", "host-b"] {
            MultibotView::apply_host_bridge_event_to_app(
                host,
                1,
                UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![session.clone()],
                }),
                &rt,
                cx,
            );
            for request_id in ["one", "two"] {
                let prompt = PermissionPrompt {
                    session_id: session.id.clone(),
                    request_id: request_id.into(),
                    agent: AgentKind::Claude,
                    tool_name: "Bash".into(),
                    summary: "echo safe".into(),
                    detail: None,
                    reason: None,
                    can_allow_for_session: false,
                    created_at_ms: 0,
                };
                MultibotView::apply_host_bridge_event_to_app(
                    host,
                    1,
                    UiBridgeEvent::Server(ServerEvent::PermissionRequest { prompt }),
                    &rt,
                    cx,
                );
            }
        }
        for request_id in ["one", "two"] {
            MultibotView::apply_host_bridge_event_to_app(
                "host-a",
                1,
                UiBridgeEvent::Server(ServerEvent::PermissionResolved {
                    session_id: session.id.clone(),
                    request_id: request_id.into(),
                }),
                &rt,
                cx,
            );
            let waiting = cx.global::<SharedAppStore>().host_connections["host-a"].sessions[0]
                .waiting_for_permission;
            assert_eq!(waiting, request_id == "one");
        }
        // A stale connection cannot resurrect an approval.
        assert!(!MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            0,
            UiBridgeEvent::Server(ServerEvent::PermissionRequest {
                prompt: PermissionPrompt {
                    session_id: session.id.clone(),
                    request_id: "stale".into(),
                    agent: AgentKind::Claude,
                    tool_name: "Bash".into(),
                    summary: "ignored".into(),
                    detail: None,
                    reason: None,
                    can_allow_for_session: false,
                    created_at_ms: 0
                }
            }),
            &rt,
            cx
        ));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            let a = canonical_session_key("host-a", session.agent, &session.id);
            let b = canonical_session_key("host-b", session.agent, &session.id);
            assert!(!v.chat_state.pending_permissions.contains_key(&a));
            assert_eq!(v.chat_state.pending_permissions[&b].len(), 2);
            for (host, summary) in &mut v.connection.host_sessions {
                if host == "host-a" {
                    summary.waiting_for_permission = true;
                }
            }
            v.sync_sessions_to_shared(cx);
            assert!(
                !cx.global::<SharedAppStore>().host_connections["host-a"].sessions[0]
                    .waiting_for_permission
            );
            assert!(
                cx.global::<SharedAppStore>().host_connections["host-b"].sessions[0]
                    .waiting_for_permission
            );
            MultibotView::disconnect_host_on_app("host-b", cx);
            v.sync_from_shared_store(cx);
            assert!(v.chat_state.pending_permissions.is_empty());
        })
    })
    .unwrap();
}

/// A Codex approval is the same card as Claude's and must close when it is answered; a card
/// keyed by a guessed agent would leak the banner on every Codex chat.
#[gpui_kit::test]
fn codex_approvals_open_and_close_the_same_card(cx: &mut TestAppContext) {
    use multibot_proto::PermissionPrompt;
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (_rx, _shutdown) = cx.update(|cx| install_test_host(cx, "host-a"));
    let session = make_session("approval", AgentKind::Codex, "Codex approval", false);
    let key = canonical_session_key("host-a", AgentKind::Codex, &session.id);
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![session.clone()],
            }),
            &rt,
            cx,
        );
        MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::PermissionRequest {
                prompt: PermissionPrompt {
                    session_id: session.id.clone(),
                    request_id: "approval-cmd".into(),
                    agent: AgentKind::Codex,
                    tool_name: "Bash".into(),
                    summary: "cargo test".into(),
                    detail: None,
                    reason: None,
                    can_allow_for_session: true,
                    created_at_ms: 0,
                },
            }),
            &rt,
            cx,
        );
        {
            let store = cx.global::<SharedAppStore>();
            assert_eq!(store.pending_permissions[&key].len(), 1);
            assert!(
                store.host_connections["host-a"].sessions[0].waiting_for_permission,
                "the Codex card must mark the chat as waiting"
            );
        }
        MultibotView::apply_host_bridge_event_to_app(
            "host-a",
            1,
            UiBridgeEvent::Server(ServerEvent::PermissionResolved {
                session_id: session.id.clone(),
                request_id: "approval-cmd".into(),
            }),
            &rt,
            cx,
        );
        let store = cx.global::<SharedAppStore>();
        assert!(
            store.pending_permissions.is_empty(),
            "an answered Codex approval must not leak its card"
        );
        assert!(!store.host_connections["host-a"].sessions[0].waiting_for_permission);
    });
}

#[gpui_kit::test]
fn background_session_updates_skip_noops_and_wait_for_composer_quiet(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (_rx, _shutdown) = cx.update(|cx| install_test_host(cx, "typing-host"));
    let active = make_session("active", AgentKind::Claude, "Active", false);
    let mut background = make_session("background", AgentKind::Claude, "Background", false);
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "typing-host",
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![active.clone(), background.clone()],
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.main_surface = MainSurface::Chat;
            v.selection.selected_session = Some(active.clone());
            v.selection.selected_session_host = Some("typing-host".into());
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
    })
    .unwrap();
    cx.run_until_parked();
    let count = Arc::new(AtomicU64::new(0));
    let observed = count.clone();
    let _observer = cx.update(|cx| {
        cx.observe(&view, move |_, _| {
            observed.fetch_add(1, Ordering::SeqCst);
        })
    });
    let renders = view.read_with(cx, |v, _| v.chat_state.render_count);
    background.updated_at_ms += 100;
    background.context_tokens = Some(12345);
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "typing-host",
            1,
            UiBridgeEvent::Server(ServerEvent::SessionUpdated {
                session: background.clone(),
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(count.load(Ordering::SeqCst), 0);
    view.read_with(cx, |v, _| {
        assert_eq!(v.chat_state.render_count, renders);
        assert_eq!(
            v.connection
                .sessions
                .iter()
                .find(|s| s.id == background.id)
                .unwrap()
                .context_tokens,
            Some(12345)
        );
    });
    cx.update_window(handle, |_, window, cx| window.input("h", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(count.load(Ordering::SeqCst), 0);
    for title in ["Busy", "Still busy", "Latest background title"] {
        background.title = title.into();
        cx.update(|cx| {
            MultibotView::apply_host_bridge_event_to_app(
                "typing-host",
                1,
                UiBridgeEvent::Server(ServerEvent::SessionUpdated {
                    session: background.clone(),
                }),
                &rt,
                cx,
            );
        });
        cx.run_until_parked();
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(view.read_with(cx, |v, _| v.chat_state.sidebar_notify_timer.is_some()));
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.update_window(handle, |_, window, cx| window.input("i", cx))
        .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(
        count.load(Ordering::SeqCst),
        0,
        "another keystroke extends the quiet period"
    );
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "one redraw for the entire burst"
    );
    assert!(view.read_with(cx, |v, _| v.chat_state.sidebar_notify_timer.is_none()));
    count.store(0, Ordering::SeqCst);
    cx.update_window(handle, |_, window, cx| window.input("!", cx))
        .unwrap();
    cx.run_until_parked();
    let mut updated_active = active;
    updated_active.title = "Active update".into();
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "typing-host",
            1,
            UiBridgeEvent::Server(ServerEvent::SessionUpdated {
                session: updated_active,
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    assert!(
        count.load(Ordering::SeqCst) > 0,
        "active session updates must not wait"
    );
}

#[test]
fn configured_host_targets_connect_remote_and_local_hosts_together() {
    let remote = multibot_core::SshHostConfig {
        name: "vps".into(),
        hostname: "vps.example.invalid".into(),
        user: "ubuntu".into(),
        port: 22,
        identity_file: None,
    };
    let settings = MultibotSettings {
        ssh_hosts: vec![remote.clone()],
        local_projects_dir: Some("~/Documents/GitHub".into()),
        ..Default::default()
    };
    let local_bin = PathBuf::from("/opt/multibot/multibotd");
    let targets = MultibotView::configured_host_targets(&settings, Some(local_bin.clone()), None);
    assert_eq!(
        targets,
        vec![
            (
                "localhost".into(),
                DaemonTarget::local(local_bin.clone(), &settings),
            ),
            (
                "vps".into(),
                DaemonTarget::RemoteSsh {
                    host: remote.clone(),
                    bundled_linux_binary: None,
                },
            ),
        ]
    );

    let remote_only = MultibotView::configured_host_targets(&settings, None, None);
    assert_eq!(remote_only.len(), 1);
    assert!(
        matches!(&remote_only[0], (label, DaemonTarget::RemoteSsh { .. }) if label.as_str() == "vps")
    );

    let disabled = MultibotSettings {
        enable_local_host: false,
        ..settings
    };
    let targets = MultibotView::configured_host_targets(&disabled, Some(local_bin), None);
    assert_eq!(targets.len(), 1);
    assert!(
        matches!(&targets[0], (label, DaemonTarget::RemoteSsh { .. }) if label.as_str() == "vps")
    );
}

#[gpui_kit::test]
fn saving_the_local_projects_folder_restarts_this_pc_and_updates_ctrl_t(cx: &mut TestAppContext) {
    use multibot_core::workspaces::PaletteRow;

    let (handle, view) = open_test_view_with_entity(cx);
    let (_rx_local, _shutdown_local) = cx.update(|cx| install_test_host(cx, "localhost"));
    let (_rx_vps, _shutdown_vps) = cx.update(|cx| install_test_host(cx, "vps"));
    let projects_dir = |cx: &App| match &cx.global::<SharedAppStore>().host_connections["localhost"]
        .target
    {
        DaemonTarget::LocalBinary { projects_dir, .. } => projects_dir.clone(),
        other => panic!("unexpected target {other:?}"),
    };
    let generation =
        |cx: &App| cx.global::<SharedAppStore>().host_connections["localhost"].connection_gen;

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.sync_from_shared_store(cx));
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-hosts", cx);
        window.render_frame(cx);
        assert!(window.try_find("local-projects-dir").is_some());

        // (typed text, stored folder, daemon starts so far)
        for (typed, stored, starts) in [
            ("projects", None, 1),
            ("  ~/Documents/GitHub ", Some("~/Documents/GitHub"), 2),
            ("~/Documents/GitHub", Some("~/Documents/GitHub"), 2),
        ] {
            view.update(cx, |v, cx| {
                v.inputs.local_projects_dir_input.update(cx, |input, cx| {
                    input.set_value(typed, window, cx);
                });
            });
            window.render_frame(cx);
            window.click("save-local-projects-dir", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).settings.local_projects_dir.as_deref(), stored);
            let shared = &cx.global::<SharedAppStore>().settings;
            assert_eq!(shared.local_projects_dir.as_deref(), stored);
            assert_eq!(projects_dir(cx).as_deref(), stored);
            assert_eq!(generation(cx), starts, "{typed:?}");
        }

        // While This PC is disconnected the folder is kept for its next start.
        MultibotView::disconnect_host_on_app("localhost", cx);
        let stopped = generation(cx);
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.inputs.local_projects_dir_input.update(cx, |input, cx| {
                input.set_value("  ", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("save-local-projects-dir", cx);
        assert_eq!(view.read(cx).settings.local_projects_dir, None);
        assert_eq!(projects_dir(cx), None);
        assert_eq!(generation(cx), stopped);
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let (_rx_local, _shutdown_local) = cx.update(|cx| install_test_host(cx, "localhost"));
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.settings.local_projects_dir = Some("~/Documents/GitHub".into());
            v.sync_settings_to_shared(cx);
            v.sync_from_shared_store(cx);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_draft_project_palette(window, cx));
        let mut chords = Vec::new();
        for query in ["fresh", "valentinyeo/fresh"] {
            for row in view.read(cx).build_palette_rows(query, now_unix_ms()) {
                if let PaletteRow::Command { id, chord, .. } = row
                    && (id.starts_with("pal-draft-create-project:")
                        || id.starts_with("pal-draft-clone-project:"))
                {
                    chords.push(chord);
                }
            }
        }
        for expected in ["This PC · ~/Documents/GitHub/fresh", "vps · ~/projects/fresh"] {
            assert_eq!(
                chords.iter().filter(|chord| *chord == expected).count(),
                2,
                "{chords:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn localhost_appears_in_new_chat_pickers_alongside_remote_host_and_sessions_coexist(
    cx: &mut TestAppContext,
) {
    use crate::palette::{DraftLauncherScope, PaletteMode};
    use multibot_core::workspaces::PaletteRow;

    let mut settings = MultibotSettings::default();
    settings.ssh_hosts.push(multibot_core::SshHostConfig {
        name: "vps".into(),
        hostname: "vps.example.invalid".into(),
        user: "ubuntu".into(),
        port: 22,
        identity_file: None,
    });
    let (handle, view) = open_test_view_with_settings(cx, settings, WindowOptions::default());
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (mut rx_local, _shutdown_local) = cx.update(|cx| install_test_host(cx, "localhost"));
    let (mut rx_remote, _shutdown_remote) = cx.update(|cx| install_test_host(cx, "vps"));
    let local_session = make_session("local-chat", AgentKind::Claude, "Local chat", false);
    let remote_session = make_session("remote-chat", AgentKind::Codex, "Remote chat", false);
    cx.update(|cx| {
        for (host, session) in [
            ("localhost", local_session.clone()),
            ("vps", remote_session.clone()),
        ] {
            assert!(MultibotView::apply_host_bridge_event_to_app(
                host,
                1,
                UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![session],
                }),
                &rt,
                cx,
            ));
        }
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_sessions.len(), 2);
        assert!(
            store
                .host_sessions
                .iter()
                .any(|(host, s)| host == "localhost" && s.id == local_session.id)
        );
        assert!(
            store
                .host_sessions
                .iter()
                .any(|(host, s)| host == "vps" && s.id == remote_session.id)
        );
        assert_eq!(store.connection_status, "2/2 hosts · 2 sessions");
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.selection.selected_session = Some(local_session.clone());
            v.selection.selected_session_host = Some("localhost".into());
            assert_eq!(v.active_session_host(), "localhost");
            assert!(v.connection.host_txs.contains_key("localhost"));
            assert!(v.connection.host_txs.contains_key("vps"));
            v.handle_daemon_server_event_with_hint(
                "localhost",
                ServerEvent::ProjectDirs {
                    directories: vec!["/home/valentin/projects/local-app".into()],
                    git_remotes: Default::default(),
                    github_repos: Default::default(),
                },
                false,
                cx,
            );
            v.handle_daemon_server_event_with_hint(
                "vps",
                ServerEvent::ProjectDirs {
                    directories: vec!["/srv/vps-app".into()],
                    git_remotes: Default::default(),
                    github_repos: Default::default(),
                },
                false,
                cx,
            );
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
                .host,
            "localhost"
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::DraftProjectPicker {
                scope: DraftLauncherScope::All,
            }
        );
        let local_requests: Vec<_> = std::iter::from_fn(|| rx_local.try_recv().ok()).collect();
        assert!(
            local_requests
                .iter()
                .any(|req| matches!(req, ClientRequest::ListProjectDirs)),
            "localhost must be asked for project folders"
        );
        let remote_requests: Vec<_> = std::iter::from_fn(|| rx_remote.try_recv().ok()).collect();
        assert!(
            remote_requests
                .iter()
                .any(|req| matches!(req, ClientRequest::ListProjectDirs)),
            "remote host must still be asked for project folders"
        );
        let rows = view.read(cx).build_palette_rows("", now_unix_ms());
        let draft_choices: Vec<(String, String, Option<String>)> = rows
            .iter()
            .filter_map(|row| match row {
                PaletteRow::Command { id, label, chord, .. } => id
                    .strip_prefix("pal-draft-project:")
                    .and_then(|choice| serde_json::from_str::<(String, Option<String>)>(choice).ok())
                    .map(|(_host, cwd)| (label.clone(), chord.clone(), cwd)),
                _ => None,
            })
            .collect();
        assert!(
            draft_choices
                .iter()
                .any(|(_, chord, cwd)| chord == "This PC" && cwd.is_none()),
            "localhost host choice missing: {draft_choices:?}"
        );
        assert!(
            draft_choices
                .iter()
                .any(|(_, chord, cwd)| chord == "vps" && cwd.is_none()),
            "vps host choice missing: {draft_choices:?}"
        );
        let local_folder_row = rows
            .iter()
            .find_map(|row| match row {
                PaletteRow::Command {
                    id, label, chord, ..
                } if label == "local-app"
                    && chord == "This PC · /home/valentin/projects/local-app" =>
                {
                    Some(id.clone())
                }
                _ => None,
            })
            .expect("localhost project folder row missing");
        let create_rows = view.read(cx).build_palette_rows("fresh-local-folder", now_unix_ms());
        assert!(
            create_rows.iter().any(|row| matches!(
                row,
                PaletteRow::Command { label, chord, .. }
                    if label == "Create folder “fresh-local-folder” on This PC"
                        && chord == "This PC · ~/projects/fresh-local-folder"
            )),
            "localhost must offer creating a new local folder: {create_rows:?}"
        );
        window.click(local_folder_row.clone(), cx);
        window.render_frame(cx);
        {
            let draft = view.read(cx).chat_state.draft_session.as_ref().unwrap();
            assert_eq!(draft.host, "localhost");
            assert_eq!(
                draft.cwd.as_deref(),
                Some("/home/valentin/projects/local-app")
            );
        }
        window.click("prompt-input", cx);
        window.input("hello local", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let local_spawns: Vec<_> = std::iter::from_fn(|| rx_local.try_recv().ok())
            .filter_map(|req| match req {
                ClientRequest::SpawnSession {
                    agent,
                    cwd,
                    initial_prompt,
                    ..
                } => Some((agent, cwd, initial_prompt)),
                _ => None,
            })
            .collect();
        assert_eq!(
            local_spawns,
            vec![(
                AgentKind::Claude,
                "/home/valentin/projects/local-app".to_string(),
                Some("hello local".to_string()),
            )]
        );
        let remote_spawns = std::iter::from_fn(|| rx_remote.try_recv().ok())
            .filter(|req| matches!(req, ClientRequest::SpawnSession { .. }))
            .count();
        assert_eq!(remote_spawns, 0);

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        window.input("new claude", cx);
        window.render_frame(cx);
        window.click("pal-cmd-spawn-claude", cx);
        window.render_frame(cx);
        let mode = view.read(cx).palette_state.mode.clone();
        assert!(
            matches!(mode, PaletteMode::HostPicker(_)),
            "expected new-session host picker, got {mode:?}"
        );
        let picker_rows = view.read(cx).build_palette_rows("", now_unix_ms());
        assert!(matches!(
            &picker_rows[0],
            PaletteRow::Command { label, chord, .. } if label == "localhost" && chord == "Current"
        ));
        assert!(matches!(
            &picker_rows[1],
            PaletteRow::Command { label, .. } if label == "vps"
        ));
        assert!(window.try_find("pal-spawn-host-0").is_some());
        assert!(window.try_find("pal-spawn-host-1").is_some());
    })
    .unwrap();
}

fn ssh_config(name: &str) -> multibot_core::SshHostConfig {
    multibot_core::SshHostConfig {
        name: name.into(),
        hostname: format!("{}.example.invalid", name.replace(' ', "-")),
        user: "dev".into(),
        port: 22,
        identity_file: None,
    }
}

fn laptops(names: &[&str]) -> Vec<multibot_proto::BridgeMachineInfo> {
    names
        .iter()
        .map(|name| multibot_proto::BridgeMachineInfo {
            machine: (*name).into(),
            os: "windows".into(),
            arch: "x86_64".into(),
            daemon_version: "0.1.0".into(),
            connected_at_ms: 0,
        })
        .collect()
}

fn install_test_server(cx: &mut App, label: &str) -> mpsc::UnboundedReceiver<ClientRequest> {
    let (rx, _shutdown) = install_test_host(cx, label);
    cx.global_mut::<SharedAppStore>()
        .host_connections
        .get_mut(label)
        .unwrap()
        .target = DaemonTarget::RemoteSsh {
        host: ssh_config(label),
        bundled_linux_binary: None,
    };
    rx
}

/// Sends the laptops `server` announces through the app's own event handler.
fn announce(cx: &mut App, rt: &Arc<tokio::runtime::Runtime>, server: &str, names: &[&str]) {
    assert!(MultibotView::apply_host_bridge_event_to_app(
        server,
        1,
        UiBridgeEvent::Server(ServerEvent::BridgeMachines {
            machines: laptops(names)
        }),
        rt,
        cx
    ));
}

fn host_generation(cx: &App, host: &str) -> u64 {
    cx.global::<SharedAppStore>().host_connections[host].connection_gen
}

fn laptop_server(cx: &App, machine: &str) -> String {
    match &cx.global::<SharedAppStore>().host_connections[machine].target {
        DaemonTarget::SshBridge { via_host, .. } => via_host.name.clone(),
        other => panic!("unexpected target {other:?}"),
    }
}

#[test]
fn bridge_targets_leave_out_this_computer_and_configured_names() {
    use crate::app::bridges::reconcile_bridge_targets;

    let announced = HashMap::from([(
        "VPS Contabo".to_string(),
        laptops(&["VALP1GEN7", "valx13s", "localhost", "home-pc", "bad;name", ""]),
    )]);
    let servers = HashMap::from([("VPS Contabo".to_string(), ssh_config("VPS Contabo"))]);
    let configured = HashSet::from(["Home-PC".to_string()]);
    for local_machine in ["valp1gen7", " ValP1Gen7\r\n"] {
        let targets = reconcile_bridge_targets(
            &announced,
            &servers,
            local_machine,
            &configured,
            &HashMap::new(),
        );
        assert_eq!(
            targets.into_iter().collect::<Vec<_>>(),
            vec![(
                "valx13s".to_string(),
                ("VPS Contabo".to_string(), ssh_config("VPS Contabo"))
            )]
        );
    }
}

#[test]
fn bridge_targets_use_one_server_per_laptop_and_fail_over() {
    use crate::app::bridges::reconcile_bridge_targets;

    const CONTABO: &str = "VPS Contabo";
    const HETZNER: &str = "VPS Hetzner";
    let both: &[&str] = &[CONTABO, HETZNER];
    let contabo: &[&str] = &[CONTABO];
    let hetzner: &[&str] = &[HETZNER];
    let nobody: &[&str] = &[];
    // (servers that announce it, connected servers, current server, expected server)
    let cases = [
        (both, both, None, Some(CONTABO)),
        (both, both, Some(CONTABO), Some(CONTABO)),
        (both, both, Some(HETZNER), Some(HETZNER)),
        (hetzner, both, Some(CONTABO), Some(HETZNER)),
        (both, hetzner, Some(CONTABO), Some(HETZNER)),
        (contabo, hetzner, Some(CONTABO), None),
        (nobody, both, Some(CONTABO), None),
    ];
    for (announcing, connected, current, expected) in cases {
        let announced: HashMap<_, _> = announcing
            .iter()
            .map(|label| (label.to_string(), laptops(&["valp1gen7"])))
            .collect();
        let servers: HashMap<_, _> = connected
            .iter()
            .map(|label| (label.to_string(), ssh_config(label)))
            .collect();
        let current_via: HashMap<_, _> = current
            .iter()
            .map(|label| ("valp1gen7".to_string(), ssh_config(label)))
            .collect();
        let targets = reconcile_bridge_targets(
            &announced,
            &servers,
            "valx13s",
            &HashSet::new(),
            &current_via,
        );
        let expected: Vec<_> = expected
            .iter()
            .map(|label| {
                (
                    "valp1gen7".to_string(),
                    (label.to_string(), ssh_config(label)),
                )
            })
            .collect();
        assert_eq!(
            targets.into_iter().collect::<Vec<_>>(),
            expected,
            "{announcing:?} {connected:?} {current:?}"
        );
    }
}

#[gpui_kit::test]
fn announced_laptop_becomes_a_host_and_leaves_without_a_trace(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    cx.update(|cx| {
        let _rx = install_test_server(cx, "VPS Contabo");
        let this_computer = multibot_proto::local_machine_name();
        announce(cx, &rt, "VPS Contabo", &["valp1gen7", &this_computer]);
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_connections.len(), 2);
        assert_eq!(
            store.host_connections["valp1gen7"].target,
            DaemonTarget::SshBridge {
                via_host: ssh_config("VPS Contabo"),
                machine: "valp1gen7".into(),
            }
        );

        // Every change on the server repeats the whole list. A live session must survive that.
        let first = host_generation(cx, "valp1gen7");
        announce(cx, &rt, "VPS Contabo", &["valp1gen7", "valx13s-2"]);
        assert_eq!(host_generation(cx, "valp1gen7"), first);
        announce(cx, &rt, "VPS Contabo", &["valp1gen7"]);
        assert!(
            !cx.global::<SharedAppStore>()
                .host_connections
                .contains_key("valx13s-2")
        );

        assert!(MultibotView::apply_host_bridge_event_to_app(
            "valp1gen7",
            first,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![make_session("s1", AgentKind::Claude, "On the P1", false)],
            }),
            &rt,
            cx
        ));
        assert_eq!(
            cx.global::<SharedAppStore>().host_sessions[0].0,
            "valp1gen7"
        );

        announce(cx, &rt, "VPS Contabo", &[]);
        let store = cx.global::<SharedAppStore>();
        assert!(!store.host_connections.contains_key("valp1gen7"));
        assert!(store.host_sessions.is_empty());
        assert!(store.sessions.is_empty());

        // Back again: nothing of the first connection may reach the new one.
        announce(cx, &rt, "VPS Contabo", &["valp1gen7"]);
        let second = host_generation(cx, "valp1gen7");
        assert!(second > first);
        assert!(!MultibotView::apply_host_bridge_event_to_app(
            "valp1gen7",
            first,
            UiBridgeEvent::Disconnected("late".into()),
            &rt,
            cx
        ));
        let store = cx.global::<SharedAppStore>();
        assert!(store.host_connections["valp1gen7"].shutdown_tx.is_some());
    });
}

#[gpui_kit::test]
fn laptop_moves_to_the_other_server_and_goes_with_the_last_one(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    cx.update(|cx| {
        let _rx_contabo = install_test_server(cx, "VPS Contabo");
        let _rx_hetzner = install_test_server(cx, "VPS Hetzner");
        announce(cx, &rt, "VPS Hetzner", &["valp1gen7"]);
        announce(cx, &rt, "VPS Contabo", &["valp1gen7"]);
        assert_eq!(laptop_server(cx, "valp1gen7"), "VPS Hetzner");
        assert_eq!(cx.global::<SharedAppStore>().host_connections.len(), 3);

        let first = host_generation(cx, "valp1gen7");
        assert!(MultibotView::apply_host_bridge_event_to_app(
            "VPS Hetzner",
            1,
            UiBridgeEvent::Disconnected("gone".into()),
            &rt,
            cx
        ));
        assert_eq!(laptop_server(cx, "valp1gen7"), "VPS Contabo");
        assert!(host_generation(cx, "valp1gen7") > first);

        MultibotView::disconnect_host_on_app("VPS Contabo", cx);
        let store = cx.global::<SharedAppStore>();
        assert!(!store.host_connections.contains_key("valp1gen7"));
        assert!(store.vps_bridge_machines.is_empty());
    });
}

#[gpui_kit::test]
fn dropped_laptop_retries_only_while_it_is_announced(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    cx.update(|cx| {
        let _rx = install_test_server(cx, "VPS Contabo");
        announce(cx, &rt, "VPS Contabo", &["valp1gen7"]);
        let generation = host_generation(cx, "valp1gen7");
        assert!(MultibotView::apply_host_bridge_event_to_app(
            "valp1gen7",
            generation,
            UiBridgeEvent::Disconnected("dropped".into()),
            &rt,
            cx
        ));
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_connections["valp1gen7"].reconnect_attempt, 1);

        // The next announcement does not wait for the retry.
        announce(cx, &rt, "VPS Contabo", &["valp1gen7"]);
        let generation = host_generation(cx, "valp1gen7");
        assert!(
            cx.global::<SharedAppStore>().host_connections["valp1gen7"]
                .shutdown_tx
                .is_some()
        );

        cx.global_mut::<SharedAppStore>()
            .vps_bridge_machines
            .clear();
        assert!(!MultibotView::apply_host_bridge_event_to_app(
            "valp1gen7",
            generation,
            UiBridgeEvent::Disconnected("asleep".into()),
            &rt,
            cx
        ));
        assert!(
            !cx.global::<SharedAppStore>()
                .host_connections
                .contains_key("valp1gen7")
        );
    });
}

#[gpui_kit::test]
fn laptop_gets_no_peer_list_and_no_upgrade_notice(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    cx.update(|cx| {
        let _rx = install_test_server(cx, "VPS Contabo");
        cx.global_mut::<SharedAppStore>().settings.ssh_hosts = vec![
            ssh_config("VPS Contabo"),
            multibot_core::SshHostConfig {
                hostname: "valp1gen7".into(),
                ..ssh_config("P1 over SSH")
            },
        ];
        announce(cx, &rt, "VPS Contabo", &["valp1gen7"]);
        let generation = host_generation(cx, "valp1gen7");
        let (req_tx, mut requests) = mpsc::unbounded_channel();
        MultibotView::apply_host_bridge_event_to_app(
            "valp1gen7",
            generation,
            UiBridgeEvent::Connected {
                host_label: "valp1gen7".into(),
                req_tx,
            },
            &rt,
            cx,
        );
        for version in ["0.0.1", multibot_proto::build_version()] {
            MultibotView::apply_host_bridge_event_to_app(
                "valp1gen7",
                generation,
                UiBridgeEvent::Server(ServerEvent::HelloAck {
                    protocol_version: 1,
                    hostname: "valp1gen7".into(),
                    daemon_version: version.into(),
                    binary_hash: "deadbeef1234".into(),
                    pid: 99,
                }),
                &rt,
                cx,
            );
            let store = cx.global::<SharedAppStore>();
            assert_eq!(store.daemon_notice, None, "{version}");
            assert!(!store.host_connections["valp1gen7"].daemon_upgrade_attempted);
        }
        cx.global::<SharedAppStore>().share_peer_hosts();
        let sent: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok()).collect();
        assert!(sent.contains(&ClientRequest::ListHarnesses));
        assert!(
            !sent
                .iter()
                .any(|request| matches!(request, ClientRequest::SyncPeers { .. })),
            "{sent:?}"
        );
    });
}

/// Whether `session` is unread in the window and in the store every window shares.
fn assert_unread(
    view: &Entity<MultibotView>,
    session: &SessionSummary,
    unread: bool,
    context: &str,
    cx: &mut TestAppContext,
) {
    let key = canonical_session_key("host-a", session.agent, &session.id);
    cx.update(|cx| {
        for store in [
            &view.read(cx).sidebar_state.workspace_store,
            &cx.global::<SharedAppStore>().workspace_store,
        ] {
            assert_eq!(store.is_session_unread(&key, session), unread, "{context}");
        }
    });
}

#[gpui_kit::test]
fn open_chat_stays_unread_until_the_window_is_focused(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (_rx, _shutdown) = cx.update(|cx| install_test_host(cx, "host-a"));
    let mut session = make_session("open", AgentKind::Claude, "Open", false);
    session.needs_attention = true;
    let send = |event: ServerEvent, cx: &mut TestAppContext| {
        cx.update(|cx| {
            assert!(MultibotView::apply_host_bridge_event_to_app(
                "host-a",
                1,
                UiBridgeEvent::Server(event),
                &rt,
                cx,
            ));
        });
        cx.run_until_parked();
    };
    let reply = |session: &mut SessionSummary, id: &str| {
        session.updated_at_ms += 1_000;
        session.last_assistant_id = Some(id.into());
        session.last_assistant_ms = Some(session.updated_at_ms);
        ServerEvent::SessionUpdated {
            session: session.clone(),
        }
    };
    let focus = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
    };
    send(
        ServerEvent::Sessions {
            sessions: vec![session.clone()],
        },
        cx,
    );
    cx.update_window(handle, |_, window, cx| {
        assert!(!window.is_window_active());
        view.update(cx, |v, cx| {
            v.open_session_on_host("host-a".into(), session.clone(), false, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_unread(&view, &session, false, "opening a chat reads it", cx);

    send(reply(&mut session, "reply-1"), cx);
    assert_unread(&view, &session, true, "reply in the background", cx);
    focus(cx);
    assert_unread(&view, &session, false, "focusing the window", cx);
    send(reply(&mut session, "reply-2"), cx);
    assert_unread(&view, &session, false, "reply while focused", cx);

    gpui_kit::VisualTestContext::from_window(handle, cx).deactivate_window();
    cx.run_until_parked();
    send(reply(&mut session, "reply-3"), cx);
    assert_unread(&view, &session, true, "reply after switching away", cx);
    focus(cx);
    assert_unread(&view, &session, false, "coming back", cx);

    gpui_kit::VisualTestContext::from_window(handle, cx).deactivate_window();
    cx.run_until_parked();
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            let key = v.session_key_for(&session);
            v.sidebar_state.workspace_store.mark_session_unread(&key);
            v.sync_workspace_to_shared(cx);
        });
    });
    focus(cx);
    assert_unread(&view, &session, true, "a manual unread mark survives", cx);
}

#[gpui_kit::test]
fn first_session_list_clears_old_dots_and_later_chats_stay_unread(cx: &mut TestAppContext) {
    let (_handle, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (_rx, _shutdown) = cx.update(|cx| install_test_host(cx, "host-a"));
    let finished = |id: &str, age_ms: i64| {
        let mut session = make_session(id, AgentKind::Claude, id, false);
        session.updated_at_ms -= age_ms;
        session.needs_attention = true;
        session.last_assistant_id = Some(format!("{id}-reply"));
        session.last_assistant_ms = Some(session.updated_at_ms);
        session
    };
    // The newest chat opens by itself, so the checks use the ones behind it.
    let newest = finished("newest", 0);
    let mut old = finished("old", 5_000);
    let mut approval = finished("approval", 6_000);
    approval.waiting_for_permission = true;
    let later = finished("later", 1_000);
    let send = |event: ServerEvent, cx: &mut TestAppContext| {
        cx.update(|cx| {
            assert!(MultibotView::apply_host_bridge_event_to_app(
                "host-a",
                1,
                UiBridgeEvent::Server(event),
                &rt,
                cx,
            ));
        });
        cx.run_until_parked();
    };
    send(
        ServerEvent::Sessions {
            sessions: vec![newest.clone(), old.clone(), approval.clone()],
        },
        cx,
    );
    assert_unread(&view, &old, false, "old chat never opened", cx);
    assert_unread(&view, &approval, true, "open approval", cx);

    send(
        ServerEvent::Sessions {
            sessions: vec![newest, later.clone(), old.clone(), approval],
        },
        cx,
    );
    assert_unread(&view, &later, true, "chat from a later list", cx);

    old.updated_at_ms += 10_000;
    old.last_assistant_id = Some("old-new-reply".into());
    old.last_assistant_ms = Some(old.updated_at_ms);
    send(
        ServerEvent::SessionUpdated {
            session: old.clone(),
        },
        cx,
    );
    assert_unread(&view, &old, true, "new reply in an old chat", cx);
}
