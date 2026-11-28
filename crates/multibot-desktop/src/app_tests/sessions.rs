use super::*;

#[gpui_kit::test]
fn shared_app_store_syncs_across_ctrl_n_windows_and_decrements_count_on_close(
    cx: &mut TestAppContext,
) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);

    assert_eq!(
        cx.update(|cx| cx.global::<SharedAppStore>().window_count),
        2
    );

    let s1 = make_session("sync-1", AgentKind::Claude, "Synced", false);
    cx.update_window(handle1, |_, _window, cx| {
        view1.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.sync_sessions_to_shared(cx);
            v.toggle_active_favorite(cx);
            v.toggle_unread_only(cx);
        });
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle2, |_, _window, cx| {
        let v2 = view2.read(cx);
        assert_eq!(v2.connection.sessions.len(), 1);
        assert_eq!(v2.connection.sessions[0].id, "sync-1");
        assert!(v2.sidebar_state.unread_only);
        let key = v2.session_key_for(&s1);
        assert!(v2.sidebar_state.workspace_store.is_favorite(&key));
    })
    .unwrap();

    drop(view2);
    cx.update_window(handle2, |_, window, _cx| {
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();

    assert_eq!(
        cx.update(|cx| cx.global::<SharedAppStore>().window_count),
        1
    );
    let _ = (handle1, view1);
}

#[gpui_kit::test]
fn select_session_uses_chat_cache_frame0_and_discards_late_stale_history(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let sa = make_session("sa", AgentKind::Claude, "Session A", false);
        let sb = make_session("sb", AgentKind::Claude, "Session B", false);

        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sa.clone(), sb.clone()];
            let key_a = CacheKey::new("local", AgentKind::Claude, "sa");
            let key_b = CacheKey::new("local", AgentKind::Claude, "sb");
            v.history.chat_cache.put(
                key_a,
                CachedSession {
                    source_path: sa.source_path.clone(),
                    messages: vec![ChatMessage {
                        id: "a1".into(),
                        role: MessageRole::Assistant,
                        text: "Cached A".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            );
            v.history.chat_cache.put(
                key_b,
                CachedSession {
                    source_path: sb.source_path.clone(),
                    messages: vec![ChatMessage {
                        id: "b1".into(),
                        role: MessageRole::Assistant,
                        text: "Cached B".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            );

            // Switch A -> B -> A synchronously from memory cache
            v.select_session(sa.clone(), cx);
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].text, "Cached A");

            v.select_session(sb.clone(), cx);
            assert_eq!(v.history.messages[0].text, "Cached B");

            v.select_session(sa.clone(), cx);
            assert_eq!(v.history.messages[0].text, "Cached A");

            // Late ServerEvent::History for B updates B's cache only and NEVER corrupts active A
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::History {
                    session_id: "sb".into(),
                    messages: vec![ChatMessage {
                        id: "b2".into(),
                        role: MessageRole::Assistant,
                        text: "Fresh B".into(),
                        ..Default::default()
                    }],
                    oldest_offset: Some(0),
                    latest_offset: Some(128),
                    has_more: false,
                    file_size: Some(128),
                    file_mtime_ms: Some(1000),
                    probe_sha256: Some("abc".into()),
                    todos: Vec::new(),
                }),
                cx,
            );
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].text, "Cached A");
            let cached_b = v
                .history
                .chat_cache
                .get(&CacheKey::new("local", AgentKind::Claude, "sb"))
                .unwrap();
            assert_eq!(cached_b.messages[0].text, "Fresh B");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn delete_and_archive_session_switch_transcript_cleanly_without_stale_leak(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (tx, _rx) = mpsc::unbounded_channel();
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
        });
        let s1 = make_session("del1", AgentKind::Claude, "Alpha", false);
        let s2 = make_session("del2", AgentKind::Claude, "Beta", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.history.chat_cache.put(
                CacheKey::new("local", AgentKind::Claude, "del1"),
                CachedSession {
                    source_path: s1.source_path.clone(),
                    messages: vec![ChatMessage {
                        id: "a1".into(),
                        role: MessageRole::Assistant,
                        text: "Alpha secret transcript".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            );
            v.history.chat_cache.put(
                CacheKey::new("local", AgentKind::Claude, "del2"),
                CachedSession {
                    source_path: s2.source_path.clone(),
                    messages: vec![ChatMessage {
                        id: "b1".into(),
                        role: MessageRole::Assistant,
                        text: "Beta transcript".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            );
            v.select_session(s1.clone(), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).history.messages[0].text,
            "Alpha secret transcript"
        );

        // DeleteSession (Ctrl+Shift+W) switches transcript cleanly to Beta (zero stale Alpha leak)
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "del2");
            assert_eq!(v.history.messages.len(), 1);
            assert_eq!(v.history.messages[0].text, "Beta transcript");
            assert_eq!(
                v.history
                    .active_switch_token
                    .as_ref()
                    .unwrap()
                    .key
                    .session_id,
                "del2"
            );
        }

        window.press("ctrl-shift-e", cx);
        window.press("ctrl-shift-e", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert!(
                v.selection.selected_session.is_none(),
                "Done removes the final active chat"
            );
            assert!(
                v.history.messages.is_empty(),
                "the final chat must not leave a stale transcript"
            );
            assert!(v.history.active_switch_token.is_none());
            let key = v.session_key_for(&s2);
            assert!(
                v.sidebar_state
                    .workspace_store
                    .waiting_sessions
                    .contains_key(&key)
            );
        }
    })
    .unwrap();
}
