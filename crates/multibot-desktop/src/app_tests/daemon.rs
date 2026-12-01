use super::*;

#[gpui_kit::test]
fn host_interrupt_notices_report_success_and_real_failures(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (_rx, _shutdown) = cx.update(|cx| install_test_host(cx, "interrupt-host"));
    cx.update_window(handle, |_, _, cx| {
        let runtime = view.read(cx).runtime.clone();
        let session = make_session("interrupt", AgentKind::Claude, "Interrupt", true);
        cx.global_mut::<SharedAppStore>()
            .host_connections
            .get_mut("interrupt-host")
            .unwrap()
            .sessions = vec![session];
        for (ok, detail) in [
            (true, "Stopped chat (press Stop again to stop 2 subworkers)"),
            (false, "no active hosted process for session"),
            (false, "process already exited"),
        ] {
            assert!(MultibotView::apply_host_bridge_event_to_app(
                "interrupt-host",
                1,
                UiBridgeEvent::Server(ServerEvent::SessionInterrupted {
                    session_id: "interrupt".into(),
                    ok,
                    detail: detail.into(),
                }),
                &runtime,
                cx
            ));
            let store = cx.global::<SharedAppStore>();
            assert_eq!(
                store.daemon_notice.as_deref(),
                Some("Stopped chat (press Stop again to stop 2 subworkers)")
            );
            assert!(!store.host_connections["interrupt-host"].sessions[0].working);
        }
        MultibotView::apply_host_bridge_event_to_app(
            "interrupt-host",
            1,
            UiBridgeEvent::Server(ServerEvent::SessionInterrupted {
                session_id: "interrupt".into(),
                ok: false,
                detail: "permission denied".into(),
            }),
            &runtime,
            cx,
        );
        assert_eq!(
            cx.global::<SharedAppStore>().daemon_notice.as_deref(),
            Some("permission denied")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn hello_ack_remote_upgrade_is_strictly_one_shot_and_guards_connection_gen(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            let target = DaemonTarget::RemoteSsh {
                host: multibot_core::SshHostConfig {
                    name: "vps".into(),
                    hostname: "10.0.0.2".into(),
                    user: "ubuntu".into(),
                    port: 22,
                    identity_file: None,
                },
                bundled_linux_binary: Some(PathBuf::from("/nonexistent/multibotd-linux-x86_64")),
            };

            // Simulate post-upgrade reconnect preserving daemon_upgrade_attempted = true
            let (old_tx, mut old_rx) = oneshot::channel::<()>();
            let gen_before = {
                let store = cx.global_mut::<SharedAppStore>();
                store.daemon_upgrade_attempted = true;
                store.connection_shutdown_tx = Some(old_tx);
                store.connection_gen
            };

            v.connect_to_target_internal("vps".into(), target, false, cx);
            {
                let store = cx.global::<SharedAppStore>();
                assert_eq!(store.connection_gen, gen_before + 1);
                assert!(
                    store.daemon_upgrade_attempted,
                    "post-upgrade reconnect must preserve daemon_upgrade_attempted = true"
                );
            }
            assert!(
                matches!(old_rx.try_recv(), Err(oneshot::error::TryRecvError::Closed)),
                "reconnecting must drop previous shutdown_tx to terminate superseded task"
            );

            // Second mismatched HelloAck must NOT re-trigger upgrade (shows drift notice only)
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::HelloAck {
                    protocol_version: 1,
                    hostname: "vps".into(),
                    daemon_version: "0.0.1".into(),
                    binary_hash: "deadbeef1234".into(),
                    pid: 99,
                }),
                cx,
            );
            let notice = v.notice.as_deref().unwrap_or("");
            assert!(
                notice.contains("differs from desktop"),
                "expected drift notice without infinite upgrade loop, got: {notice:?}"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_window_daemon_event_fanout_and_unread_pill_sync(cx: &mut TestAppContext) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);

    let s1 = make_session("mw1", AgentKind::Claude, "Win1 Sess", false);
    let s2 = make_session("mw2", AgentKind::Claude, "Win2 Sess", false);

    cx.update_window(handle1, |_, _window, cx| {
        view1.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.select_session(s1.clone(), cx);
            v.sync_sessions_to_shared(cx);
            v.toggle_unread_only(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle2, |_, _window, cx| {
        view2.update(cx, |v, cx| {
            v.select_session(s2.clone(), cx);
        });
        assert!(view2.read(cx).sidebar_state.unread_only);
    })
    .unwrap();

    // Daemon History, HistoryAppend, and Commands arriving on Window 1 fan out to Window 2
    cx.update_window(handle1, |_, window, cx| {
        view1.update(cx, |v, cx| {
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::History {
                    session_id: "mw2".into(),
                    messages: vec![ChatMessage {
                        id: "w2-m1".into(),
                        role: MessageRole::Assistant,
                        text: "Hello Window 2".into(),
                        ..Default::default()
                    }],
                    oldest_offset: Some(0),
                    latest_offset: Some(64),
                    has_more: false,
                    file_size: Some(64),
                    file_mtime_ms: Some(1000),
                    probe_sha256: Some("p2".into()),
                    todos: Vec::new(),
                }),
                cx,
            );
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::HistoryAppend {
                    session_id: "mw2".into(),
                    messages: vec![ChatMessage {
                        id: "w2-m2".into(),
                        role: MessageRole::Assistant,
                        text: "Live append Window 2".into(),
                        ..Default::default()
                    }],
                    latest_offset: Some(128),
                    working: Some(false),
                    todos: Vec::new(),
                    probe_sha256: Some("p2b".into()),
                }),
                cx,
            );
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::Commands {
                    agent: AgentKind::Claude,
                    cwd: Some("/srv/app".into()),
                    items: vec![SlashCommandItem {
                        name: "fanout-cmd".into(),
                        description: "Synced command".into(),
                        trigger: "/".into(),
                        source: "project".into(),
                        opens_in_terminal: false,
                    }],
                }),
                cx,
            );
        });
        // Clicking #sidebar-unread-only-pill clears unread_only AND syncs to Window 2
        window.render_frame(cx);
        window.click("sidebar-unread-only-pill", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle2, |_, _window, cx| {
        let v2 = view2.read(cx);
        assert_eq!(
            v2.history
                .messages
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Hello Window 2", "Live append Window 2"]
        );
        assert!(
            v2.slash_picker_state
                .effective_catalog(AgentKind::Claude, TriggerMode::Slash)
                .iter()
                .any(|c| c.name == "fanout-cmd")
        );
        assert!(
            !v2.sidebar_state.unread_only,
            "clicking #sidebar-unread-only-pill must sync to sibling Ctrl+N windows"
        );
    })
    .unwrap();
    let _ = (handle1, view1, handle2, view2);
}

#[gpui_kit::test]
fn app_scoped_daemon_connection_survives_window1_close_guards_stale_disconnect_and_reconnects_closed_tx(
    cx: &mut TestAppContext,
) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle1, |_, _, cx| view1.read(cx).runtime.clone())
        .unwrap();

    let target_a = DaemonTarget::RemoteSsh {
        host: multibot_core::SshHostConfig {
            name: "host-a".into(),
            hostname: "10.0.0.11".into(),
            user: "ubuntu".into(),
            port: 22,
            identity_file: None,
        },
        bundled_linux_binary: None,
    };
    let target_b = DaemonTarget::RemoteSsh {
        host: multibot_core::SshHostConfig {
            name: "host-b".into(),
            hostname: "10.0.0.22".into(),
            user: "ubuntu".into(),
            port: 22,
            identity_file: None,
        },
        bundled_linux_binary: None,
    };

    // Part (b): Window 1 connects to Host A (conn_gen = 1), then Window 2 switches to Host B
    // (conn_gen = 2). A late Disconnected from Host A (conn_gen = 1) MUST be ignored!
    let (shutdown_a_tx, mut shutdown_a_rx) = oneshot::channel::<()>();
    let (req_a_tx, _req_a_rx) = mpsc::unbounded_channel::<ClientRequest>();
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.connection_gen = 1;
        store.connection_shutdown_tx = Some(shutdown_a_tx);
        store.connected_target = Some(target_a.clone());
        store.connected_host = Some("host-a".into());
        store.bump_revision();
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Connected {
                host_label: "host-a".into(),
                req_tx: req_a_tx,
            },
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    // Window 2 switches to Host B -> global connection_gen increments to 2 & drops Host A shutdown_tx
    cx.update_window(handle2, |_, _window, cx| {
        view2.update(cx, |v, cx| {
            v.connect_to_target("host-b".into(), target_b.clone(), cx);
        });
    })
    .unwrap();
    assert!(
        matches!(
            shutdown_a_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ),
        "switching to Host B from Window 2 must drop Host A's global shutdown_tx"
    );
    let gen_b = cx.update(|cx| cx.global::<SharedAppStore>().connection_gen);
    assert_eq!(gen_b, 2);

    // Install a controllable shutdown handle + live daemon_tx for Host B (conn_gen = 2)
    let (shutdown_b_tx, mut shutdown_b_rx) = oneshot::channel::<()>();
    let (req_b_tx, req_b_rx) = mpsc::unbounded_channel::<ClientRequest>();
    cx.update(|cx| {
        cx.global_mut::<SharedAppStore>().connection_shutdown_tx = Some(shutdown_b_tx);
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            gen_b,
            UiBridgeEvent::Connected {
                host_label: "host-b".into(),
                req_tx: req_b_tx,
            },
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    // Late UiBridgeEvent::Disconnected from Host A (conn_gen = 1) must be IGNORED!
    let stale_accepted = cx.update(|cx| {
        MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Disconnected("Disconnected from host-a".into()),
            &rt,
            cx,
        )
    });
    assert!(!stale_accepted, "stale conn_gen=1 event must be rejected");
    cx.run_until_parked();
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert!(
            store.daemon_tx.as_ref().is_some_and(|tx| !tx.is_closed()),
            "stale Host A Disconnected must NOT wipe Host B's live daemon_tx"
        );
        assert_eq!(store.connection_status, "Connected: host-b");
    });

    // Part (a): Close Window 1 while Window 2 stays open -> SharedAppStore connection stays LIVE!
    drop(view1);
    cx.update_window(handle1, |_, window, _cx| {
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| cx.global::<SharedAppStore>().window_count),
        1
    );
    assert!(
        matches!(
            shutdown_b_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ),
        "closing Window 1 while Window 2 is open must NOT drop SharedAppStore.connection_shutdown_tx"
    );
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert!(store.connection_shutdown_tx.is_some());
        assert!(store.daemon_tx.as_ref().is_some_and(|tx| !tx.is_closed()));
    });

    // Surviving Window 2 still receives App-scoped ServerEvents cleanly
    let live_sess = make_session(
        "survive-1",
        AgentKind::Claude,
        "Alive After W1 Close",
        false,
    );
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            gen_b,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![live_sess.clone()],
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();
    cx.update_window(handle2, |_, _window, cx| {
        let v2 = view2.read(cx);
        assert_eq!(v2.connection.sessions.len(), 1);
        assert_eq!(v2.connection.sessions[0].id, "survive-1");
        assert!(
            v2.connection
                .daemon_tx
                .as_ref()
                .is_some_and(|tx| !tx.is_closed())
        );
    })
    .unwrap();

    // If daemon_tx IS closed, Ctrl+Shift+R (ReconnectSession) must NOT falsely report
    // "Refreshed daemon sessions." — it must reconnect via SharedAppStore.connected_target!
    drop(req_b_rx);
    cx.update_window(handle2, |_, window, cx| {
        assert!(
            view2
                .read(cx)
                .connection
                .daemon_tx
                .as_ref()
                .is_some_and(|tx| tx.is_closed())
        );
        window.render_frame(cx);
        window.press("ctrl-shift-r", cx);
        window.render_frame(cx);
        let v2 = view2.read(cx);
        assert_ne!(
            v2.notice.as_deref(),
            Some("Refreshed daemon sessions."),
            "ReconnectSession must not falsely report refresh on a closed daemon_tx"
        );
        assert!(
            v2.connection
                .connection_status
                .starts_with("Connecting to host-b"),
            "ReconnectSession must reconnect closed daemon_tx, got: {}",
            v2.connection.connection_status
        );
    })
    .unwrap();
    assert_eq!(
        cx.update(|cx| cx.global::<SharedAppStore>().connection_gen),
        gen_b + 1
    );

    // Closing the LAST remaining window (window_count == 0) tears down global shutdown_tx & daemon_tx
    drop(view2);
    cx.update_window(handle2, |_, window, _cx| {
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.window_count, 0);
        assert!(store.connection_shutdown_tx.is_none());
        assert!(store.daemon_tx.is_none());
    });
}
