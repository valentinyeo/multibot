use super::*;

#[gpui_kit::test]
fn load_older_history_sends_none_probe_and_clears_pending_on_select_or_tail(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    cx.update_window(handle, |_, _window, cx| {
        let s1 = make_session("p1", AgentKind::Claude, "Paged", false);
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(req_tx);
            v.connection.sessions = vec![s1.clone()];
            let key = CacheKey::new("local", AgentKind::Claude, "p1");
            v.history.chat_cache.put(
                key,
                CachedSession {
                    source_path: s1.source_path.clone(),
                    messages: vec![ChatMessage {
                        id: "m-new".into(),
                        role: MessageRole::Assistant,
                        text: "Newest".into(),
                        ..Default::default()
                    }],
                    oldest_offset: 1000,
                    consumed_offset: 2000,
                    has_more: true,
                    probe_sha256: Some("eof-probe-at-2000".into()),
                    ..Default::default()
                },
            );
            v.select_session(s1.clone(), cx);
            // Drain initial select_session requests
            while req_rx.try_recv().is_ok() {}

            assert!(v.load_older_history(cx));
            match req_rx.try_recv().expect("expected ReadHistory") {
                ClientRequest::ReadHistory {
                    before_offset,
                    known_probe,
                    ..
                } => {
                    assert_eq!(before_offset, Some(1000));
                    assert_eq!(
                        known_probe, None,
                        "load_older_history must NOT pass EOF probe_sha256 as known_probe"
                    );
                }
                other => panic!("unexpected request: {other:?}"),
            }

            assert!(v.is_loading_older_history());
            assert!(!v.load_older_history(cx));
            assert!(
                req_rx.try_recv().is_err(),
                "in-flight requests are deduplicated"
            );

            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::Error {
                    code: "read_history_failed".into(),
                    message: "temporary read failure".into(),
                }),
                cx,
            );
            assert!(!v.is_loading_older_history());
            assert!(v.load_older_history(cx), "failed pages can be retried");
            assert!(req_rx.try_recv().is_ok());

            // Older page response prepends cleanly and clears pending_older_page_before
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::History {
                    session_id: "p1".into(),
                    messages: vec![ChatMessage {
                        id: "m-old".into(),
                        role: MessageRole::User,
                        text: "Older".into(),
                        ..Default::default()
                    }],
                    oldest_offset: Some(0),
                    latest_offset: Some(1000),
                    has_more: false,
                    file_size: Some(2000),
                    file_mtime_ms: Some(1000),
                    probe_sha256: None,
                    todos: Vec::new(),
                }),
                cx,
            );
            assert_eq!(
                v.history
                    .messages
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["m-old", "m-new"]
            );
            assert!(!v.history.pending_older_page_before.contains_key("p1"));

            // Stale pending_older_page_before is cleared by non-older tail History
            v.history
                .pending_older_page_before
                .insert("p1".into(), 1000);
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::History {
                    session_id: "p1".into(),
                    messages: vec![ChatMessage {
                        id: "m-tail".into(),
                        role: MessageRole::Assistant,
                        text: "Fresh tail".into(),
                        ..Default::default()
                    }],
                    oldest_offset: Some(1500),
                    latest_offset: Some(2500),
                    has_more: true,
                    file_size: Some(2500),
                    file_mtime_ms: Some(2000),
                    probe_sha256: Some("probe-2500".into()),
                    todos: Vec::new(),
                }),
                cx,
            );
            assert!(!v.history.pending_older_page_before.contains_key("p1"));
            assert_eq!(
                v.history
                    .messages
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["m-tail"]
            );

            // Stale pending_older_page_before is also cleared on select_session
            v.history
                .pending_older_page_before
                .insert("p1".into(), 1500);
            v.select_session(s1, cx);
            assert!(!v.history.pending_older_page_before.contains_key("p1"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_window_structural_older_page_pagination_prepends_without_clobbering_tail_or_disk_cache(
    cx: &mut TestAppContext,
) {
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let cache_dir = std::env::temp_dir().join(format!(
        "multibot-m6-r3-pagination-cache-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&cache_dir).unwrap();

    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle1, |_, _, cx| view1.read(cx).runtime.clone())
        .unwrap();
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    let sess_a = make_session("sess-a", AgentKind::Claude, "Session A", false);
    let sess_b = make_session("sess-b", AgentKind::Claude, "Session B", false);

    // Configure shared connection + Tier-2 disk cache directory on both windows
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.connection_gen = 1;
        store.connected_host = Some("local".into());
        store.daemon_tx = Some(req_tx);
        store.sessions = vec![sess_a.clone(), sess_b.clone()];
        store.bump_revision();
    });
    cx.run_until_parked();

    cx.update_window(handle1, |_, _window, cx| {
        view1.update(cx, |v, cx| {
            v.history.chat_cache.dir = Some(cache_dir.clone());
            v.select_session(sess_a.clone(), cx);
        });
    })
    .unwrap();
    cx.update_window(handle2, |_, _window, cx| {
        view2.update(cx, |v, cx| {
            v.history.chat_cache.dir = Some(cache_dir.clone());
            v.select_session(sess_a.clone(), cx);
        });
    })
    .unwrap();
    while req_rx.try_recv().is_ok() {}

    // Step 1: Both windows receive Session A tail (oldest=10920, latest=11700, file_size=11700)
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-a".into(),
                messages: vec![
                    ChatMessage {
                        id: "msg-029".into(),
                        role: MessageRole::User,
                        text: "Message 29".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "msg-030".into(),
                        role: MessageRole::Assistant,
                        text: "Message 30".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(10920),
                latest_offset: Some(11700),
                has_more: true,
                file_size: Some(11700),
                file_mtime_ms: Some(1_700_000_000_000),
                probe_sha256: Some("b2ddfa98de80".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    // Step 2: Window 2 initiates older-page pagination (oldest=10140, latest=10920, file_size=11700)
    cx.update_window(handle2, |_, _window, cx| {
        view2.update(cx, |v, cx| {
            assert!(v.load_older_history(cx));
        });
    })
    .unwrap();
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-a".into(),
                messages: vec![
                    ChatMessage {
                        id: "msg-027".into(),
                        role: MessageRole::User,
                        text: "Message 27".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "msg-028".into(),
                        role: MessageRole::Assistant,
                        text: "Message 28".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(10140),
                latest_offset: Some(10920),
                has_more: true,
                file_size: Some(11700),
                file_mtime_ms: Some(1_700_000_000_000),
                probe_sha256: Some("e3ea997a5645".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    // BOTH Window 1 and Window 2 must have prepended [msg-027, msg-028] ahead of [msg-029, msg-030]!
    let key_a = CacheKey::new("local", AgentKind::Claude, "sess-a");
    for (label, handle, view) in [("Window 1", handle1, &view1), ("Window 2", handle2, &view2)] {
        cx.update_window(handle, |_, _window, cx| {
            let v = view.read(cx);
            let ids: Vec<&str> = v.history.messages.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(
                ids,
                vec!["msg-027", "msg-028", "msg-029", "msg-030"],
                "{label} must preserve newest tail and prepend older page"
            );
            let cached = v
                .history
                .chat_cache
                .get(&key_a)
                .expect("cached tail present");
            assert_eq!(cached.oldest_offset, 10140);
            assert_eq!(cached.consumed_offset, 11700);
            assert_eq!(cached.probe_sha256.as_deref(), Some("b2ddfa98de80"));
        })
        .unwrap();
    }

    // Verify Tier-2 disk cache STILL holds the newest tail (NOT clobbered by older page!)
    let mut disk_checker = ChatCache::new(cache_dir.clone());
    match disk_checker.load_from_disk(&key_a) {
        multibot_core::cache::DiskLoadResult::Hit(disk_sess) => {
            let disk_ids: Vec<&str> = disk_sess.messages.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(disk_ids, vec!["msg-029", "msg-030"]);
            assert_eq!(disk_sess.consumed_offset, 11700);
            assert_eq!(disk_sess.probe_sha256.as_deref(), Some("b2ddfa98de80"));
        }
        other => panic!("expected Tier-2 disk cache hit for Session A, got: {other:?}"),
    }

    // Step 3: Window 1 switches to Session B and clears Session A from its memory cache
    // (while pending_switch_tokens still holds Session A). Window 2 loads another older page
    // [msg-025, msg-026] -> Window 1's view AND Session A's Tier-2 disk cache stay intact!
    cx.update_window(handle1, |_, _window, cx| {
        view1.update(cx, |v, cx| {
            v.select_session(sess_b.clone(), cx);
            v.history.messages = vec![ChatMessage {
                id: "b-only".into(),
                role: MessageRole::Assistant,
                text: "Session B message".into(),
                ..Default::default()
            }];
            v.history.chat_cache.remove_memory(&key_a);
        });
    })
    .unwrap();
    cx.update_window(handle2, |_, _window, cx| {
        view2.update(cx, |v, cx| {
            assert!(v.load_older_history(cx));
        });
    })
    .unwrap();
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-a".into(),
                messages: vec![
                    ChatMessage {
                        id: "msg-025".into(),
                        role: MessageRole::User,
                        text: "Message 25".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "msg-026".into(),
                        role: MessageRole::Assistant,
                        text: "Message 26".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(9360),
                latest_offset: Some(10140),
                has_more: true,
                file_size: Some(11700),
                file_mtime_ms: Some(1_700_000_000_000),
                probe_sha256: Some("aaaa11112222".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    // Window 1 stayed cleanly on Session B and did NOT cache truncated Session A
    cx.update_window(handle1, |_, _window, cx| {
        let v1 = view1.read(cx);
        assert_eq!(v1.selection.selected_session.as_ref().unwrap().id, "sess-b");
        assert_eq!(
            v1.history
                .messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b-only"]
        );
        assert!(v1.history.chat_cache.get(&key_a).is_none());
    })
    .unwrap();
    // Window 2 now has all 6 messages
    cx.update_window(handle2, |_, _window, cx| {
        let v2 = view2.read(cx);
        assert_eq!(
            v2.history
                .messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "msg-025", "msg-026", "msg-027", "msg-028", "msg-029", "msg-030"
            ]
        );
    })
    .unwrap();
    // Tier-2 disk cache for Session A is STILL completely uncorrupted!
    match disk_checker.load_from_disk(&key_a) {
        multibot_core::cache::DiskLoadResult::Hit(disk_sess) => {
            let disk_ids: Vec<&str> = disk_sess.messages.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(disk_ids, vec!["msg-029", "msg-030"]);
            assert_eq!(disk_sess.consumed_offset, 11700);
            assert_eq!(disk_sess.probe_sha256.as_deref(), Some("b2ddfa98de80"));
        }
        other => panic!("expected intact Tier-2 disk cache for Session A, got: {other:?}"),
    }

    let _ = (handle1, view1, handle2, view2);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[gpui_kit::test]
fn partial_trailing_line_history_loads_cold_warm_and_truncated_reset(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    let sess = make_session("sess-partial", AgentKind::Claude, "Active Partial", true);
    let key = CacheKey::new("local", AgentKind::Claude, "sess-partial");

    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.connection_gen = 1;
        store.connected_host = Some("local".into());
        store.daemon_tx = Some(req_tx);
        store.sessions = vec![sess.clone()];
        store.bump_revision();
    });
    cx.run_until_parked();

    // 1. Cold-open uncached session with partial trailing line (latest_offset=138 < file_size=214)
    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            v.select_session(sess.clone(), cx);
        });
    })
    .unwrap();
    while req_rx.try_recv().is_ok() {}

    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-partial".into(),
                messages: vec![
                    ChatMessage {
                        id: "u1".into(),
                        role: MessageRole::User,
                        text: "Hello agent".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "a1".into(),
                        role: MessageRole::Assistant,
                        text: "Working on it...".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(0),
                latest_offset: Some(138),
                has_more: false,
                file_size: Some(214),
                file_mtime_ms: Some(1_700_000_000_000),
                probe_sha256: Some("probe-138".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, _window, cx| {
        let v = view.read(cx);
        let ids: Vec<&str> = v.history.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["u1", "a1"],
            "cold-open uncached session with partial trailing line must NOT be dropped"
        );
        let cached = v
            .history
            .chat_cache
            .get(&key)
            .expect("cold-open must populate Tier-1 cache");
        assert_eq!(cached.oldest_offset, 0);
        assert_eq!(cached.consumed_offset, 138);
        assert_eq!(cached.file_size, 214);
    })
    .unwrap();

    // 2. Warm-refresh cached session where file grew with partial trailing line (500 < 530)
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-partial".into(),
                messages: vec![
                    ChatMessage {
                        id: "u1".into(),
                        role: MessageRole::User,
                        text: "Hello agent".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "a1".into(),
                        role: MessageRole::Assistant,
                        text: "Working on it...".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "u2".into(),
                        role: MessageRole::User,
                        text: "Follow up".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "a2".into(),
                        role: MessageRole::Assistant,
                        text: "Second reply".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(0),
                latest_offset: Some(500),
                has_more: false,
                file_size: Some(530),
                file_mtime_ms: Some(1_700_000_001_000),
                probe_sha256: Some("probe-500".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, _window, cx| {
        let v = view.read(cx);
        let ids: Vec<&str> = v.history.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["u1", "a1", "u2", "a2"],
            "warm-refresh with partial trailing line must update messages cleanly"
        );
        let cached = v
            .history
            .chat_cache
            .get(&key)
            .expect("cached session present");
        assert_eq!(cached.consumed_offset, 500);
        assert_eq!(cached.file_size, 530);
    })
    .unwrap();

    // 3. Truncated/rotated reset with partial trailing line (cached_file_size=11700 -> 119 < 156)
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-partial".into(),
                messages: vec![
                    ChatMessage {
                        id: "old-29".into(),
                        role: MessageRole::User,
                        text: "Old 29".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "old-30".into(),
                        role: MessageRole::Assistant,
                        text: "Old 30".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(10920),
                latest_offset: Some(11700),
                has_more: true,
                file_size: Some(11700),
                file_mtime_ms: Some(1_700_000_002_000),
                probe_sha256: Some("probe-11700".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-partial".into(),
                messages: vec![ChatMessage {
                    id: "rot-1".into(),
                    role: MessageRole::User,
                    text: "Fresh rotated partial".into(),
                    ..Default::default()
                }],
                oldest_offset: Some(0),
                latest_offset: Some(119),
                has_more: false,
                file_size: Some(156),
                file_mtime_ms: Some(1_700_000_003_000),
                probe_sha256: Some("probe-119".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, _window, cx| {
        let v = view.read(cx);
        let ids: Vec<&str> = v.history.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["rot-1"],
            "truncated/rotated reset with partial trailing line must replace stale cache cleanly"
        );
        let cached = v
            .history
            .chat_cache
            .get(&key)
            .expect("cached session present");
        assert_eq!(cached.oldest_offset, 0);
        assert_eq!(cached.consumed_offset, 119);
        assert_eq!(cached.file_size, 156);
        assert!(!cached.has_more);
    })
    .unwrap();

    let _ = (handle, view);
}

#[gpui_kit::test]
fn rotated_truncated_fallback_during_pending_older_page_replaces_stale_transcript(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle, |_, _, cx| view.read(cx).runtime.clone())
        .unwrap();
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    let sess = make_session("sess-rot", AgentKind::Claude, "Rotated Session", false);
    let key = CacheKey::new("local", AgentKind::Claude, "sess-rot");

    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.connection_gen = 1;
        store.connected_host = Some("local".into());
        store.daemon_tx = Some(req_tx);
        store.sessions = vec![sess.clone()];
        store.bump_revision();
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            v.select_session(sess.clone(), cx);
        });
    })
    .unwrap();
    while req_rx.try_recv().is_ok() {}

    // Test BOTH newline-terminated (149/149) AND partial-trailing-line (119/156) rotated fallbacks
    for (variant, latest, fsize, msg_id) in [
        ("newline-terminated", 149u64, 149u64, "rotated-001"),
        (
            "partial-trailing-line",
            119u64,
            156u64,
            "rotated-partial-001",
        ),
    ] {
        // Seed pre-truncation tail (oldest=11667, latest=12501, file_size=12501)
        cx.update(|cx| {
            assert!(MultibotView::apply_daemon_bridge_event_to_app(
                1,
                UiBridgeEvent::Server(ServerEvent::History {
                    session_id: "sess-rot".into(),
                    messages: vec![
                        ChatMessage {
                            id: "old-029".into(),
                            role: MessageRole::User,
                            text: "Old 29".into(),
                            ..Default::default()
                        },
                        ChatMessage {
                            id: "old-030".into(),
                            role: MessageRole::Assistant,
                            text: "Old 30".into(),
                            ..Default::default()
                        },
                    ],
                    oldest_offset: Some(11667),
                    latest_offset: Some(12501),
                    has_more: true,
                    file_size: Some(12501),
                    file_mtime_ms: Some(1_700_000_000_000),
                    probe_sha256: Some("probe-12501".into()),
                    todos: Vec::new(),
                }),
                &rt,
                cx,
            ));
        });
        cx.run_until_parked();

        // Initiate load_older_history (records 11667 in BOTH local AND App-scoped pending queues)
        cx.update_window(handle, |_, _window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.load_older_history(cx));
                assert_eq!(
                    v.history.pending_older_page_before.get("sess-rot"),
                    Some(&11667)
                );
            });
        })
        .unwrap();
        assert_eq!(
            cx.update(|cx| {
                cx.global::<SharedAppStore>()
                    .pending_older_page_before
                    .get("sess-rot")
                    .cloned()
                    .map(|q| q.into_iter().collect::<Vec<_>>())
            }),
            Some(vec![11667])
        );
        while req_rx.try_recv().is_ok() {}

        // Transcript rotates/truncates while older-page request is in flight: daemon falls back
        cx.update(|cx| {
            assert!(MultibotView::apply_daemon_bridge_event_to_app(
                1,
                UiBridgeEvent::Server(ServerEvent::History {
                    session_id: "sess-rot".into(),
                    messages: vec![ChatMessage {
                        id: msg_id.into(),
                        role: MessageRole::User,
                        text: format!("Rotated ({variant})"),
                        ..Default::default()
                    }],
                    oldest_offset: Some(0),
                    latest_offset: Some(latest),
                    has_more: false,
                    file_size: Some(fsize),
                    file_mtime_ms: Some(1_700_000_005_000),
                    probe_sha256: Some(format!("probe-{latest}")),
                    todos: Vec::new(),
                }),
                &rt,
                cx,
            ));
        });
        cx.run_until_parked();

        // Must REPLACE stale transcript cleanly (ZERO prepending ahead of old-029/old-030)
        cx.update_window(handle, |_, _window, cx| {
            let v = view.read(cx);
            let ids: Vec<&str> = v.history.messages.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(
                ids,
                vec![msg_id],
                "variant={variant}: rotated fallback during pending load_older_history must replace stale transcript"
            );
            let cached = v.history.chat_cache.get(&key).expect("cached session present");
            assert_eq!(cached.oldest_offset, 0);
            assert_eq!(cached.consumed_offset, latest);
            assert_eq!(cached.file_size, fsize);
            assert!(!cached.has_more);
            assert!(
                !v.history.pending_older_page_before.contains_key("sess-rot"),
                "variant={variant}: local pending_older_page_before must be cleared"
            );
        })
        .unwrap();
        assert!(
            cx.update(|cx| {
                !cx.global::<SharedAppStore>()
                    .pending_older_page_before
                    .contains_key("sess-rot")
            }),
            "variant={variant}: App-scoped pending_older_page_before must be pruned"
        );
    }

    let _ = (handle, view);
}

#[gpui_kit::test]
fn non_contiguous_sibling_older_page_ignored_and_evicted_sibling_preserves_disk_cache(
    cx: &mut TestAppContext,
) {
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let cache_dir = std::env::temp_dir().join(format!(
        "multibot-m6-r4-noncontig-cache-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&cache_dir).unwrap();

    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);
    let (handle3, view3) = open_test_view_with_entity(cx);
    let rt = cx
        .update_window(handle1, |_, _, cx| view1.read(cx).runtime.clone())
        .unwrap();
    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();

    let sess_a = make_session("sess-a", AgentKind::Claude, "Session A", false);
    let sess_b = make_session("sess-b", AgentKind::Claude, "Session B", false);
    let key_a = CacheKey::new("local", AgentKind::Claude, "sess-a");

    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.connection_gen = 1;
        store.connected_host = Some("local".into());
        store.daemon_tx = Some(req_tx);
        store.sessions = vec![sess_a.clone(), sess_b.clone()];
        store.bump_revision();
    });
    cx.run_until_parked();

    // All 3 windows select Session A and share the isolated Tier-2 disk cache directory
    for (handle, view) in [(handle1, &view1), (handle2, &view2), (handle3, &view3)] {
        cx.update_window(handle, |_, _window, cx| {
            view.update(cx, |v, cx| {
                v.history.chat_cache.dir = Some(cache_dir.clone());
                v.select_session(sess_a.clone(), cx);
            });
        })
        .unwrap();
    }
    while req_rx.try_recv().is_ok() {}

    // Step 1: Initial tail [msg-029, msg-030] at [10920..11700] arrives on all 3 windows
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-a".into(),
                messages: vec![
                    ChatMessage {
                        id: "msg-029".into(),
                        role: MessageRole::User,
                        text: "Message 29".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "msg-030".into(),
                        role: MessageRole::Assistant,
                        text: "Message 30".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(10920),
                latest_offset: Some(11700),
                has_more: true,
                file_size: Some(11700),
                file_mtime_ms: Some(1_700_000_000_000),
                probe_sha256: Some("eof-probe-11700".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    // Step 2: Window 1 already paginated down to oldest_offset=10140 ([msg-027..msg-030]);
    // Window 2 stays at shallower oldest_offset=10920 ([msg-029, msg-030]);
    // Window 3 switches to Session B and evicts Session A from memory cache.
    cx.update_window(handle1, |_, _window, cx| {
        view1.update(cx, |v, _| {
            let mut cached = v.history.chat_cache.get(&key_a).cloned().unwrap();
            cached.messages = vec![
                ChatMessage {
                    id: "msg-027".into(),
                    role: MessageRole::User,
                    text: "Message 27".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "msg-028".into(),
                    role: MessageRole::Assistant,
                    text: "Message 28".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "msg-029".into(),
                    role: MessageRole::User,
                    text: "Message 29".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "msg-030".into(),
                    role: MessageRole::Assistant,
                    text: "Message 30".into(),
                    ..Default::default()
                },
            ];
            cached.oldest_offset = 10140;
            v.history.messages = cached.messages.clone();
            v.history.chat_cache.put(key_a.clone(), cached);
        });
    })
    .unwrap();
    cx.update_window(handle3, |_, _window, cx| {
        view3.update(cx, |v, cx| {
            v.select_session(sess_b.clone(), cx);
            v.history.messages = vec![ChatMessage {
                id: "b-only".into(),
                role: MessageRole::Assistant,
                text: "Session B".into(),
                ..Default::default()
            }];
            v.history.chat_cache.remove_memory(&key_a);
        });
    })
    .unwrap();
    while req_rx.try_recv().is_ok() {}

    // Step 3: Window 1 calls load_older_history (before_offset = 10140) and receives [9360..10140]
    cx.update_window(handle1, |_, _window, cx| {
        view1.update(cx, |v, cx| {
            assert!(v.load_older_history(cx));
        });
    })
    .unwrap();
    cx.update(|cx| {
        assert!(MultibotView::apply_daemon_bridge_event_to_app(
            1,
            UiBridgeEvent::Server(ServerEvent::History {
                session_id: "sess-a".into(),
                messages: vec![
                    ChatMessage {
                        id: "msg-025".into(),
                        role: MessageRole::User,
                        text: "Message 25".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "msg-026".into(),
                        role: MessageRole::Assistant,
                        text: "Message 26".into(),
                        ..Default::default()
                    },
                ],
                oldest_offset: Some(9360),
                latest_offset: Some(10140),
                has_more: true,
                file_size: Some(11700),
                file_mtime_ms: Some(1_700_000_000_000),
                probe_sha256: Some("probe-10140".into()),
                todos: Vec::new(),
            }),
            &rt,
            cx,
        ));
    });
    cx.run_until_parked();

    // Window 1 prepended [msg-025, msg-026] cleanly (oldest_offset = 9360)
    cx.update_window(handle1, |_, _window, cx| {
        let v1 = view1.read(cx);
        let ids: Vec<&str> = v1.history.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "msg-025", "msg-026", "msg-027", "msg-028", "msg-029", "msg-030"
            ]
        );
        let c1 = v1.history.chat_cache.get(&key_a).unwrap();
        assert_eq!(c1.oldest_offset, 9360);
        assert_eq!(c1.consumed_offset, 11700);
    })
    .unwrap();

    // Window 2 at shallower oldest_offset=10920 MUST ignore non-contiguous [9360..10140] (ZERO middle gap!)
    cx.update_window(handle2, |_, _window, cx| {
        let v2 = view2.read(cx);
        let ids: Vec<&str> = v2.history.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["msg-029", "msg-030"],
            "Window 2 must ignore non-contiguous older page and avoid creating an unreachable middle gap"
        );
        let c2 = v2.history.chat_cache.get(&key_a).unwrap();
        assert_eq!(c2.oldest_offset, 10920);
        assert_eq!(c2.consumed_offset, 11700);
    })
    .unwrap();

    // Window 3 (evicted Session A from memory) ignored the older page via is_older_page_hint=true
    cx.update_window(handle3, |_, _window, cx| {
        let v3 = view3.read(cx);
        assert_eq!(v3.selection.selected_session.as_ref().unwrap().id, "sess-b");
        let ids: Vec<&str> = v3.history.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["b-only"]);
        assert!(v3.history.chat_cache.get(&key_a).is_none());
    })
    .unwrap();

    // Tier-2 disk cache for Session A is completely intact (NOT clobbered by older-only slice!)
    let mut disk_checker = ChatCache::new(cache_dir.clone());
    match disk_checker.load_from_disk(&key_a) {
        multibot_core::cache::DiskLoadResult::Hit(disk_sess) => {
            let disk_ids: Vec<&str> = disk_sess.messages.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(disk_ids, vec!["msg-029", "msg-030"]);
            assert_eq!(disk_sess.consumed_offset, 11700);
            assert_eq!(disk_sess.probe_sha256.as_deref(), Some("eof-probe-11700"));
        }
        other => panic!("expected intact Tier-2 disk cache for Session A, got: {other:?}"),
    }

    // App-scoped pending_older_page_before was cleanly consumed
    assert!(cx.update(|cx| {
        cx.global::<SharedAppStore>()
            .pending_older_page_before
            .is_empty()
    }));

    let _ = (handle1, view1, handle2, view2, handle3, view3);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[gpui_kit::test]
fn sparse_history_backfill_stops_at_visible_count_eof_or_page_cap(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        for (agent, file_size, page_messages, eof_page, expected_pages) in [
            (AgentKind::Antigravity, 512 * 1024, 1, None, 6),
            (AgentKind::Antigravity, 512 * 1024, 12, None, 2),
            (AgentKind::Antigravity, 512 * 1024, 1, Some(2), 2),
            (AgentKind::Antigravity, 1000, 1, None, 0),
            (AgentKind::Claude, 1000, 1, None, 0),
            (AgentKind::Claude, 512 * 1024, 1, Some(1), 1),
        ] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            view.update(cx, |v, cx| {
                let session = make_session("sparse", agent, "Sparse", false);
                v.connection.daemon_tx = Some(tx);
                v.connection.sessions = vec![session.clone()];
                v.history
                    .chat_cache
                    .remove_memory(&CacheKey::new("local", agent, "sparse"));
                v.select_session(session, cx);
                while rx.try_recv().is_ok() {}
                let message = |id: String| ChatMessage {
                    id,
                    role: MessageRole::User,
                    text: "Visible message".into(),
                    ..Default::default()
                };
                let history = |messages, oldest, latest, has_more| ServerEvent::History {
                    session_id: "sparse".into(),
                    messages,
                    oldest_offset: Some(oldest),
                    latest_offset: Some(latest),
                    has_more,
                    file_size: Some(file_size),
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                };
                v.handle_bridge_event(
                    UiBridgeEvent::Server(history(
                        vec![message("tail".into())],
                        10000,
                        file_size,
                        true,
                    )),
                    cx,
                );
                for page in 0..expected_pages {
                    let before = 10000 - page as u64 * 100;
                    assert!(matches!(rx.try_recv(), Ok(ClientRequest::ReadHistory {
                        before_offset: Some(offset), ..
                    }) if offset == before));
                    assert!(rx.try_recv().is_err());
                    assert!(v.chat_state.scroll.follow_bottom);
                    assert!(v.chat_state.prepend_scroll_anchor.is_none());
                    let messages = (0..page_messages)
                        .map(|i| message(format!("page-{page}-{i}")))
                        .collect();
                    v.handle_bridge_event(
                        UiBridgeEvent::Server(history(
                            messages,
                            before - 100,
                            before,
                            eof_page != Some(page + 1),
                        )),
                        cx,
                    );
                }
                assert!(rx.try_recv().is_err(), "backfill must stop");
                assert_eq!(v.history.auto_backfill_pages, expected_pages);
                assert!(!v.is_loading_older_history());
                assert!(v.chat_state.scroll.follow_bottom);
                assert_eq!(
                    v.chat_state.scroll.pending_scroll,
                    PendingScrollTarget::Bottom
                );
                assert!(v.chat_state.prepend_scroll_anchor.is_none());
                v.clear_active_session_view(cx);
                assert_eq!(v.history.auto_backfill_pages, 0);
            });
        }
    })
    .unwrap();
}
