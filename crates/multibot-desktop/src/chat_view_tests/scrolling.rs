use super::*;

#[test]
fn double_g_requires_empty_composer_and_500ms_window() {
    let mut chord = NewestChord::default();
    // Empty composer -> first G arms, second G within 500ms fires
    assert!(!chord.on_char('G', "", 1000, true, false));
    assert!(chord.on_char('G', "G", 1499, true, false));
    // Third G must not immediately fire
    assert!(!chord.on_char('G', "G", 1650, true, false));

    // > 500ms does NOT fire
    assert!(!chord.on_char('G', "", 2000, true, false));
    assert!(!chord.on_char('G', "G", 2501, true, false));

    // Non-empty composer NEVER fires
    assert!(!chord.on_char('G', "hello", 3000, true, false));
    assert!(!chord.on_char('G', "helloG", 3100, true, false));
}

#[gpui_kit::test]
fn chat_scroll_late_history_follow_send_and_jump(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(SessionSummary {
                id: "scroll".into(),
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: "scroll".into(),
                    messages: chat_scroll_messages(),
                    oldest_offset: None,
                    latest_offset: None,
                    has_more: false,
                    file_size: None,
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                },
                cx,
            )
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert!(scroll.max_offset().y > px(100.0));
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert_eq!(scroll.children_count(), 40);
        assert_eq!(
            view.read(cx).chat_state.scroll.pending_scroll,
            PendingScrollTarget::None
        );

        let append = |id: &str| ServerEvent::HistoryAppend {
            session_id: "scroll".into(),
            messages: vec![ChatMessage {
                id: id.into(),
                role: MessageRole::Assistant,
                text: "New reply".into(),
                ..Default::default()
            }],
            latest_offset: None,
            working: None,
            todos: vec![],
            probe_sha256: None,
        };
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(append("reply-1"), cx)
        });
        window.render_frame(cx);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);

        view.update(cx, |_, cx| {
            scroll.set_offset(gpui_kit::point(px(0.0), px(-100.0)));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.scroll.scrolled_up);
        let old_offset = scroll.offset();
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(append("reply-2"), cx)
        });
        window.render_frame(cx);
        assert_eq!(scroll.offset(), old_offset);
        assert_eq!(
            view.read(cx)
                .chat_state
                .scroll
                .new_messages_while_scrolled_up,
            1
        );
        window.click("chat-jump-to-bottom-btn", cx);
        window.render_frame(cx);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert_eq!(
            view.read(cx)
                .chat_state
                .scroll
                .new_messages_while_scrolled_up,
            0
        );

        view.update(cx, |v, cx| {
            scroll.set_offset(gpui_kit::point(px(0.0), px(-100.0)));
            v.chat_state.scroll.sync_position(200.0);
            v.chat_state.scroll.unread_divider_msg_idx = Some(10);
            v.dispatch_text_prompt("Sent message".into(), None, cx);
        });
        window.render_frame(cx);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(view.read(cx).chat_state.scroll.follow_bottom);
        assert_eq!(view.read(cx).chat_state.scroll.unread_divider_msg_idx, None);
        assert_eq!(
            view.read(cx).chat_state.scroll.pending_scroll,
            PendingScrollTarget::None
        );
        assert!(window.try_find("chat-unread-divider").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn chat_scroll_first_visit_unread_tall_reply_aligns_new_divider_at_top(cx: &mut TestAppContext) {
    use multibot_core::cache::{CacheKey, CachedSession};
    use multibot_proto::ServerEvent;

    for cached in [false, true] {
        let (handle, view) = open_test_chat_window(cx);
        cx.update_window(handle, |_, window, cx| {
            let session = SessionSummary {
                id: format!("first-unread-{cached}"),
                agent: AgentKind::Claude,
                needs_attention: true,
                last_assistant_id: Some("reply-tail".into()),
                ..Default::default()
            };
            let mut messages = chat_scroll_messages();
            messages.extend([
                ChatMessage {
                    id: "tall-reply".into(),
                    role: MessageRole::Assistant,
                    text: "Start of the unread reply.\n\n".repeat(100),
                    ..Default::default()
                },
                ChatMessage {
                    id: "reply-tail".into(),
                    role: MessageRole::Assistant,
                    text: "End of the unread turn.".into(),
                    ..Default::default()
                },
            ]);
            view.update(cx, |v, cx| {
                if cached {
                    v.history.chat_cache.put(
                        CacheKey::new("local", session.agent, &session.id),
                        CachedSession {
                            messages: messages.clone(),
                            ..Default::default()
                        },
                    );
                }
                v.open_session_on_host("local".into(), session.clone(), false, cx);
            });
            window.render_frame(cx);
            if cached {
                assert_eq!(
                    view.read(cx).chat_state.scroll.unread_divider_msg_idx,
                    Some(40)
                );
                assert_eq!(
                    window.find("chat-unread-divider").bounds().top(),
                    view.read(cx).chat_state.scroll_handle.bounds().top(),
                );
            }
            view.update(cx, |v, cx| {
                v.handle_daemon_server_event(
                    ServerEvent::History {
                        session_id: session.id.clone(),
                        messages,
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
            let scroll = view.read(cx).chat_state.scroll_handle.clone();
            assert_eq!(scroll.children_count(), 42);
            assert_eq!(
                view.read(cx).chat_state.scroll.unread_divider_msg_idx,
                Some(40)
            );
            let row = scroll.bounds_for_item(40).unwrap();
            assert!(row.size.height > scroll.bounds().size.height);
            assert_eq!(row.top() + scroll.offset().y, scroll.bounds().top());
            let divider = window.find("chat-unread-divider");
            assert!(divider.visible());
            assert_eq!(divider.bounds().top(), scroll.bounds().top());
            let bubble = window.find("msg-bubble-40").bounds();
            assert!(bubble.top() >= divider.bounds().bottom());
            assert!(bubble.top() < scroll.bounds().bottom());
            assert!(scroll.offset().y > -scroll.max_offset().y);
            assert_eq!(
                view.read(cx).chat_state.scroll.pending_scroll,
                PendingScrollTarget::None
            );
            window.render_frame(cx);
            assert_eq!(
                window.find("chat-unread-divider").bounds().top(),
                scroll.bounds().top()
            );

            window.click("chat-jump-to-bottom-btn", cx);
            window.render_frame(cx);
            assert_eq!(scroll.offset().y, -scroll.max_offset().y);
            assert_eq!(
                view.read(cx).chat_state.scroll.pending_scroll,
                PendingScrollTarget::None
            );

            view.update(cx, |v, cx| {
                v.open_session_on_host("local".into(), session, false, cx);
            });
            window.render_frame(cx);
            let scroll = &view.read(cx).chat_state.scroll_handle;
            assert_eq!(scroll.offset().y, -scroll.max_offset().y);
            assert_eq!(view.read(cx).chat_state.scroll.unread_divider_msg_idx, None);
            assert!(window.try_find("chat-unread-divider").is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn chat_scroll_unread_cache_and_older_page_keep_the_cutoff(cx: &mut TestAppContext) {
    use multibot_core::{
        cache::{CacheKey, CachedSession},
        workspaces::{UnreadBoundary, canonical_session_key},
    };
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let session = SessionSummary {
            id: "unread-scroll".into(),
            agent: AgentKind::Claude,
            needs_attention: true,
            last_assistant_id: Some("scroll-39".into()),
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            let mut messages = chat_scroll_messages();
            messages[10].role = MessageRole::Assistant;
            messages[10].text = "Start of the returning unread reply.\n\n".repeat(100);
            v.history.chat_cache.put(
                CacheKey::new("local", session.agent, &session.id),
                CachedSession {
                    messages,
                    oldest_offset: 100,
                    consumed_offset: 200,
                    file_size: 200,
                    has_more: true,
                    ..Default::default()
                },
            );
            let key = canonical_session_key("local", session.agent, &session.id);
            v.sidebar_state.workspace_store.unread_boundaries.insert(
                key.clone(),
                UnreadBoundary {
                    last_read_assistant_id: Some("scroll-9".into()),
                    ..Default::default()
                },
            );
            v.open_session_on_host("local".into(), session.clone(), false, cx);
            assert_eq!(v.chat_state.scroll.unread_divider_msg_idx, Some(10));
            assert_eq!(
                v.sidebar_state.workspace_store.unread_boundaries[&key].last_read_assistant_id,
                session.last_assistant_id
            );
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        let cutoff = scroll.bounds_for_item(10).unwrap();
        let cutoff_top = cutoff.top();
        assert!(cutoff.size.height > scroll.bounds().size.height);
        assert_eq!(cutoff_top + scroll.offset().y, scroll.bounds().top());
        assert!(window.find("chat-unread-divider").visible());
        assert_eq!(
            window.find("chat-unread-divider").bounds().top(),
            scroll.bounds().top()
        );
        assert!(view.read(cx).chat_state.scroll.scrolled_up);
        let previous_cutoff_screen_y = cutoff_top + scroll.offset().y;
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event_with_hint(
                "local",
                ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: vec![ChatMessage {
                        id: "older".into(),
                        role: MessageRole::User,
                        text: "Earlier message\nMore history".into(),
                        ..Default::default()
                    }],
                    oldest_offset: Some(0),
                    latest_offset: Some(100),
                    has_more: false,
                    file_size: Some(200),
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                },
                true,
                cx,
            )
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.scroll.unread_divider_msg_idx,
            Some(11)
        );
        assert_eq!(
            scroll.bounds_for_item(11).unwrap().top() + scroll.offset().y,
            previous_cutoff_screen_y
        );
        assert_eq!(scroll.children_count(), 41);
    })
    .unwrap();
}

#[gpui_kit::test]
fn chat_scroll_shift_gg_capture_preserves_typing_and_drafts(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = chat_scroll_messages();
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            v.chat_state.focused_message_idx = Some(0);
            cx.notify();
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        view.update(cx, |v, cx| {
            scroll.set_offset(gpui_kit::point(px(0.0), px(-100.0)));
            v.chat_state.scroll.sync_position(200.0);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("shift-g", cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "G"
        );
        window.press("shift-g", cx);
        window.render_frame(cx);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert_eq!(
            view.read(cx).chat_state.scroll.pending_scroll,
            PendingScrollTarget::None
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            ""
        );
        assert_eq!(view.read(cx).chat_state.focused_message_idx, None);
        window.press("shift-g", cx);
        window.press("o", cx);
        window.press("o", cx);
        window.press("d", cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Good"
        );
        view.update(cx, |v, cx| {
            v.focus_chat_panel(window, cx);
            v.chat_state.focused_message_idx = Some(0);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("shift-g", cx);
        window.press("shift-g", cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, None);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Good"
        );
    })
    .unwrap();
}

#[test]
fn newest_chord_reset_disarms_on_intervening_key() {
    let mut chord = NewestChord::default();
    assert!(!chord.on_char('G', "", 1000, true, false));
    chord.reset();
    // Even if composer is back to "G" within 500ms, reset disarmed the chord.
    assert!(!chord.on_char('G', "G", 1100, true, false));
}

#[gpui_kit::test]
fn scrolling_near_top_loads_once_and_preserves_reading_anchor(cx: &mut TestAppContext) {
    use multibot_core::cache::{CacheKey, CachedSession};
    use multibot_proto::{ClientRequest, ServerEvent};
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "scroll-pages".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.connection.daemon_tx = Some(tx);
            v.history.chat_cache.put(
                CacheKey::new("local", session.agent, &session.id),
                CachedSession {
                    messages: chat_scroll_messages(),
                    oldest_offset: 1000,
                    consumed_offset: 2000,
                    has_more: true,
                    ..Default::default()
                },
            );
            v.select_session(session, cx);
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert!(scroll.max_offset().y > px(500.0));
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(
            rx.try_recv().is_err(),
            "opening at bottom must not paginate"
        );
        window.scroll(
            "chat-scroll",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                px(0.0),
                scroll.max_offset().y - px(150.0),
            )),
            cx,
        );
        window.render_frame(cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ReadHistory {
                before_offset: Some(1000),
                ..
            })
        ));
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(
            rx.try_recv().is_err(),
            "prepaint must not duplicate an in-flight page"
        );
        let old_max = scroll.max_offset().y;
        let old_offset = scroll.offset().y;
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: "scroll-pages".into(),
                    messages: chat_scroll_messages()
                        .into_iter()
                        .map(|mut message| {
                            message.id = format!("older-{}", message.id);
                            message
                        })
                        .collect(),
                    oldest_offset: Some(0),
                    latest_offset: Some(1000),
                    has_more: false,
                    file_size: Some(2000),
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                },
                cx,
            );
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            scroll.children_count(),
            80,
            "overlays must not alter message indices"
        );
        assert!(scroll.max_offset().y > old_max);
        assert_eq!(
            scroll.offset().y,
            old_offset - (scroll.max_offset().y - old_max)
        );
        assert!(!view.read(cx).chat_state.scroll.follow_bottom);
    })
    .unwrap();
}

#[gpui_kit::test]
fn older_history_pill_loads_non_overflowing_chat_and_backfill_stays_at_bottom(
    cx: &mut TestAppContext,
) {
    use multibot_core::cache::{CacheKey, CachedSession};
    use multibot_proto::{ClientRequest, ServerEvent};
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "pill-pages".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            };
            v.connection.daemon_tx = Some(tx);
            v.history.chat_cache.put(
                CacheKey::new("local", session.agent, &session.id),
                CachedSession {
                    messages: vec![ChatMessage {
                        id: "tail".into(),
                        role: MessageRole::User,
                        text: "Newest message".into(),
                        ..Default::default()
                    }],
                    oldest_offset: 1000,
                    consumed_offset: 512 * 1024,
                    file_size: 512 * 1024,
                    has_more: true,
                    ..Default::default()
                },
            );
            v.select_session(session, cx);
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert_eq!(scroll.max_offset().y, px(0.0));
        assert_eq!(scroll.children_count(), 1);
        window.click("chat-load-older-history", cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ReadHistory {
                before_offset: Some(1000),
                ..
            })
        ));
        window.click("chat-load-older-history", cx);
        assert!(rx.try_recv().is_err());
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: "pill-pages".into(),
                    messages: chat_scroll_messages(),
                    oldest_offset: Some(500),
                    latest_offset: Some(1000),
                    has_more: true,
                    file_size: Some(512 * 1024),
                    file_mtime_ms: None,
                    probe_sha256: None,
                    todos: vec![],
                },
                cx,
            );
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(scroll.max_offset().y > px(0.0));
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(view.read(cx).chat_state.scroll.follow_bottom);
        assert_eq!(scroll.children_count(), 41);
        assert!(
            rx.try_recv().is_err(),
            "enough visible messages stops backfill"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn async_history_places_new_divider_by_id_or_timestamp_and_session_updates_keep_it(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::{UnreadBoundary, canonical_session_key};
    use multibot_proto::ServerEvent;

    for by_timestamp in [false, true] {
        let (handle, view) = open_test_chat_window(cx);
        cx.update_window(handle, |_, window, cx| {
            let session = SessionSummary {
                id: format!("async-unread-{by_timestamp}"),
                agent: AgentKind::Claude,
                needs_attention: true,
                last_assistant_id: Some("scroll-39".into()),
                last_assistant_ms: Some(3_900),
                updated_at_ms: 3_900,
                ..Default::default()
            };
            let mut messages = chat_scroll_messages();
            messages[25].role = MessageRole::Assistant;
            messages[25].text = "First reply after Done.\n\n".repeat(100);
            // The timestamp case reads a boundary whose message is no longer in the slice.
            let boundary = if by_timestamp {
                UnreadBoundary {
                    last_read_assistant_id: Some("trimmed-from-slice".into()),
                    last_read_ms: 2_450,
                    manual_unread: Some(false),
                }
            } else {
                UnreadBoundary {
                    last_read_assistant_id: Some("scroll-24".into()),
                    last_read_ms: 2_400,
                    manual_unread: Some(false),
                }
            };
            view.update(cx, |v, cx| {
                let key = canonical_session_key("local", session.agent, &session.id);
                v.sidebar_state
                    .workspace_store
                    .unread_boundaries
                    .insert(key, boundary);
                v.connection.sessions = vec![session.clone()];
                v.open_session_on_host("local".into(), session.clone(), false, cx);
                assert_eq!(v.chat_state.scroll.unread_divider_msg_idx, None);
                // The live status update lands before the history round trip finishes.
                v.handle_daemon_server_event(
                    ServerEvent::SessionUpdated {
                        session: session.clone(),
                    },
                    cx,
                );
                v.handle_daemon_server_event(
                    ServerEvent::History {
                        session_id: session.id.clone(),
                        messages,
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
                assert_eq!(v.chat_state.scroll.unread_divider_msg_idx, Some(25));
            });
            window.render_frame(cx);
            let scroll = view.read(cx).chat_state.scroll_handle.clone();
            let divider = window.find("chat-unread-divider");
            assert!(divider.visible());
            assert_eq!(divider.bounds().top(), scroll.bounds().top());
            assert!(window.find("msg-bubble-25").bounds().top() >= divider.bounds().bottom());
            assert!(view.read(cx).chat_state.scroll.scrolled_up);

            // Another status update while reading must not wipe the divider.
            view.update(cx, |v, cx| {
                v.handle_daemon_server_event(
                    ServerEvent::SessionUpdated {
                        session: session.clone(),
                    },
                    cx,
                );
            });
            window.render_frame(cx);
            assert!(window.find("chat-unread-divider").visible());
            assert_eq!(
                view.read(cx).chat_state.scroll.unread_divider_msg_idx,
                Some(25)
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn selecting_unread_chat_from_stale_cache_scrolls_to_new_divider(cx: &mut TestAppContext) {
    use multibot_core::{
        cache::{CacheKey, CachedSession},
        workspaces::{UnreadBoundary, canonical_session_key},
    };
    use multibot_proto::ServerEvent;

    for (full_history, unread_count) in [(false, 2), (true, 2), (false, 40), (true, 40)] {
        let (handle, view) = open_test_chat_window(cx);
        cx.update_window(handle, |_, window, cx| {
            let session = SessionSummary {
                id: format!("stale-cache-{full_history}-{unread_count}"),
                agent: AgentKind::Claude,
                needs_attention: true,
                last_assistant_id: Some(format!("woken-{}", unread_count - 1)),
                ..Default::default()
            };
            let mut cached = chat_scroll_messages();
            cached.truncate(30);
            let woken: Vec<_> = (0..unread_count)
                .map(|i| ChatMessage {
                    id: format!("woken-{i}"),
                    role: MessageRole::Assistant,
                    text: format!("Reply {i} while this chat was Done."),
                    ..Default::default()
                })
                .collect();
            view.update(cx, |v, cx| {
                v.history.chat_cache.put(
                    CacheKey::new("local", session.agent, &session.id),
                    CachedSession {
                        messages: cached.clone(),
                        ..Default::default()
                    },
                );
                let key = canonical_session_key("local", session.agent, &session.id);
                v.sidebar_state.workspace_store.unread_boundaries.insert(
                    key,
                    UnreadBoundary {
                        last_read_assistant_id: Some("scroll-29".into()),
                        last_read_ms: 2_900,
                        manual_unread: Some(false),
                    },
                );
                // Done-advance and sidebar stepping select without the Inbox open path.
                v.select_session_on_host("local".into(), session.clone(), cx);
                assert_eq!(v.chat_state.scroll.unread_divider_msg_idx, None);
            });
            window.render_frame(cx);
            assert!(window.try_find("chat-unread-divider").is_none());

            view.update(cx, |v, cx| {
                let event = if full_history {
                    let mut all = cached.clone();
                    all.extend(woken.clone());
                    ServerEvent::History {
                        session_id: session.id.clone(),
                        messages: all,
                        oldest_offset: None,
                        latest_offset: None,
                        has_more: false,
                        file_size: None,
                        file_mtime_ms: None,
                        probe_sha256: None,
                        todos: vec![],
                    }
                } else {
                    ServerEvent::HistoryAppend {
                        session_id: session.id.clone(),
                        messages: woken.clone(),
                        latest_offset: None,
                        working: None,
                        todos: vec![],
                        probe_sha256: None,
                    }
                };
                v.handle_daemon_server_event(event, cx);
                assert_eq!(v.chat_state.scroll.unread_divider_msg_idx, Some(30));
            });
            window.render_frame(cx);
            let scroll = view.read(cx).chat_state.scroll_handle.clone();
            let offset = scroll.offset();
            for _ in 0..2 {
                view.update(cx, |_, cx| cx.notify());
                window.render_frame(cx);
                let divider = window.find("chat-unread-divider");
                assert!(divider.visible());
                assert_eq!(scroll.offset(), offset);
                let state = &view.read(cx).chat_state.scroll;
                if unread_count > 2 {
                    assert_eq!(divider.bounds().top(), scroll.bounds().top());
                    assert!(state.scrolled_up);
                    assert!(!state.follow_bottom);
                } else {
                    assert!(divider.bounds().top() > scroll.bounds().top());
                    assert!(divider.bounds().bottom() <= scroll.bounds().bottom());
                    assert_eq!(scroll.offset().y, -scroll.max_offset().y);
                    assert!(!state.scrolled_up);
                }
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn chat_scroll_offpage_unread_boundary_lands_on_the_newest_reply(cx: &mut TestAppContext) {
    use multibot_core::{
        cache::{CacheKey, CachedSession},
        workspaces::{UnreadBoundary, canonical_session_key},
    };
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let session = SessionSummary {
            id: "offpage-unread".into(),
            agent: AgentKind::Claude,
            needs_attention: true,
            last_assistant_id: Some("newest-reply".into()),
            last_assistant_ms: Some(20_100),
            updated_at_ms: 20_100,
            ..Default::default()
        };
        // A 21 MB chat ships only its newest tail, so every loaded message is newer than
        // the cutoff the user left behind while the chat sat idle.
        let stale_tail: Vec<ChatMessage> = (0..3)
            .map(|i| ChatMessage {
                id: format!("stale-{i}"),
                role: MessageRole::User,
                text: format!("Cached tail message {i}"),
                timestamp_ms: Some(1_000 + i),
                ..Default::default()
            })
            .collect();
        let mut tail: Vec<ChatMessage> = (0..40)
            .map(|i| ChatMessage {
                id: format!("tail-{i}"),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                text: format!("Tail message {i}\nSecond line\nThird line"),
                timestamp_ms: Some(10_000 + i as i64 * 100),
                ..Default::default()
            })
            .collect();
        tail.push(ChatMessage {
            id: "newest-prompt".into(),
            role: MessageRole::User,
            text: "The prompt that woke this chat".into(),
            timestamp_ms: Some(20_000),
            ..Default::default()
        });
        tail.push(ChatMessage {
            id: "newest-reply".into(),
            role: MessageRole::Assistant,
            text: "Start of the unread reply.\n\n".repeat(100),
            timestamp_ms: Some(20_100),
            ..Default::default()
        });
        let file_size = 21 * 1024 * 1024;
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![session.clone()];
            v.history.chat_cache.put(
                CacheKey::new("local", session.agent, &session.id),
                CachedSession {
                    messages: stale_tail,
                    oldest_offset: 10_000,
                    consumed_offset: file_size,
                    file_size,
                    has_more: true,
                    ..Default::default()
                },
            );
            let key = canonical_session_key("local", session.agent, &session.id);
            v.sidebar_state.workspace_store.unread_boundaries.insert(
                key,
                UnreadBoundary {
                    last_read_assistant_id: Some("trimmed-out-of-the-tail".into()),
                    last_read_ms: 500,
                    manual_unread: Some(false),
                },
            );
            v.open_session_on_host("local".into(), session.clone(), false, cx);
        });
        while rx.try_recv().is_ok() {}
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            let event = ServerEvent::History {
                session_id: session.id.clone(),
                messages: tail,
                oldest_offset: Some(10_000),
                latest_offset: Some(file_size),
                has_more: true,
                file_size: Some(file_size),
                file_mtime_ms: None,
                probe_sha256: None,
                todos: vec![],
            };
            v.handle_daemon_server_event(event, cx);
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert_eq!(
            view.read(cx).chat_state.scroll.unread_divider_msg_idx,
            Some(41),
            "an off-page cutoff must land on the newest reply, not near the top of the tail"
        );
        let divider = window.find("chat-unread-divider");
        assert!(divider.visible());
        assert_eq!(divider.bounds().top(), scroll.bounds().top());
        assert!(
            scroll.offset().y < px(-500.0),
            "opening must not leave the chat at its top, got {:?}",
            scroll.offset().y
        );
        assert!(view.read(cx).chat_state.scroll.scrolled_up);
        assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        assert!(
            rx.try_recv().is_err(),
            "opening must not fetch older pages before the divider settles"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn chat_scroll_second_same_height_chat_still_opens_at_the_bottom(cx: &mut TestAppContext) {
    use multibot_core::cache::{CacheKey, CachedSession};
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        // Both chats render the same number of same-height rows, so the view's recorded
        // content height does not change when the second one opens.
        for id in ["first-bottom", "second-bottom"] {
            let session = SessionSummary {
                id: id.into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let key = CacheKey::new("local", session.agent, &session.id);
            let messages: Vec<ChatMessage> = chat_scroll_messages()
                .into_iter()
                .map(|mut message| {
                    message.id = format!("{id}-{}", message.id);
                    message
                })
                .collect();
            view.update(cx, |v, cx| {
                v.history.chat_cache.put(
                    key,
                    CachedSession {
                        messages,
                        ..Default::default()
                    },
                );
                v.open_session_on_host("local".into(), session, false, cx);
            });
            window.render_frame(cx);
            let scroll = view.read(cx).chat_state.scroll_handle.clone();
            assert!(scroll.max_offset().y > px(100.0));
            assert_eq!(
                scroll.offset().y,
                -scroll.max_offset().y,
                "opening {id} must land at the bottom"
            );
            assert!(view.read(cx).chat_state.scroll.follow_bottom);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn turn_start_and_end_keeps_bottom_scroll_pinned_without_jumping_to_top(
    cx: &mut TestAppContext,
) {
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let session = SessionSummary {
            id: "turn-scroll-bottom".into(),
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(session.clone());
            cx.notify();
        });
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: chat_scroll_messages(),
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
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        let bottom = scroll.max_offset().y;
        assert!(bottom > px(400.0), "long chat must overflow: {bottom:?}");
        assert!(scroll.offset().y <= -bottom + px(1.0));
        assert!(view.read(cx).chat_state.scroll.follow_bottom);

        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = true;
            v.sync_busy_dots_timer(cx);
            cx.notify();
        });
        for frame in 0..3 {
            window.render_frame(cx);
            let offset = scroll.offset().y;
            assert_ne!(
                offset,
                px(0.0),
                "frame {frame}: turn start must not jump to the top"
            );
            assert_eq!(
                offset,
                -scroll.max_offset().y,
                "frame {frame}: bottom-following chat must stay pinned"
            );
            assert!(
                window.try_find("chat-busy-dots").is_some(),
                "frame {frame}: busy dots footer must mount"
            );
        }

        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = false;
            v.sync_busy_dots_timer(cx);
            cx.notify();
        });
        for frame in 0..3 {
            window.render_frame(cx);
            let offset = scroll.offset().y;
            assert_ne!(
                offset,
                px(0.0),
                "frame {frame}: turn end must not jump to the top"
            );
            assert_eq!(
                offset,
                -scroll.max_offset().y,
                "frame {frame}: bottom-following chat must stay pinned"
            );
            assert!(
                window.try_find("chat-busy-dots").is_none(),
                "frame {frame}: busy dots footer must unmount"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn turn_start_and_end_preserves_scrolled_up_position(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let session = SessionSummary {
            id: "turn-scroll-up".into(),
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(session.clone());
            cx.notify();
        });
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: chat_scroll_messages(),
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
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert!(scroll.max_offset().y > px(400.0));
        view.update(cx, |_, cx| {
            scroll.set_offset(gpui_kit::point(px(0.0), px(-200.0)));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        assert_eq!(scroll.offset().y, px(-200.0));

        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = true;
            v.sync_busy_dots_timer(cx);
            cx.notify();
        });
        for frame in 0..3 {
            window.render_frame(cx);
            assert_eq!(
                scroll.offset().y,
                px(-200.0),
                "frame {frame}: turn start must keep the scrolled-up position"
            );
            assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        }

        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = false;
            v.sync_busy_dots_timer(cx);
            cx.notify();
        });
        for frame in 0..3 {
            window.render_frame(cx);
            assert_eq!(
                scroll.offset().y,
                px(-200.0),
                "frame {frame}: turn end must keep the scrolled-up position"
            );
            assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        }
    })
    .unwrap();
}

fn reload_anchor_messages(count: usize) -> Vec<ChatMessage> {
    (0..count)
        .map(|i| ChatMessage {
            id: format!("anchor-{i}"),
            role: if i % 2 == 0 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            text: format!("Message {i}\nSecond line\nThird line"),
            timestamp_ms: Some(i as i64 * 100),
            source_byte_range: Some((i as u64 * 100, (i as u64 + 1) * 100)),
            ..Default::default()
        })
        .collect()
}

#[gpui_kit::test]
fn history_reload_keeps_scrolled_up_anchor_and_older_paged_messages(cx: &mut TestAppContext) {
    use multibot_core::cache::{CacheKey, CachedSession};
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let source_path = "/tmp/anchor-reload.jsonl";
        let session = SessionSummary {
            id: "anchor-reload".into(),
            agent: AgentKind::Claude,
            source_path: source_path.into(),
            ..Default::default()
        };
        let mut existing = reload_anchor_messages(61);
        existing[60].id = "suppressed-draft".into();
        existing[60].text = "Stop-hook rejected draft".into();
        existing[60].source_byte_range = Some((6000, 6200));
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.history.chat_cache.put(
                CacheKey::new("local", session.agent, &session.id),
                CachedSession {
                    source_path: source_path.into(),
                    file_size: 6200,
                    file_mtime_ms: 1_699_999_000_000,
                    oldest_offset: 0,
                    consumed_offset: 6200,
                    probe_sha256: Some("probe-before".into()),
                    has_more: false,
                    messages: existing,
                    ..Default::default()
                },
            );
            v.open_session_on_host("local".into(), session.clone(), false, cx);
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert!(scroll.max_offset().y > px(400.0));
        assert!(view.read(cx).chat_state.scroll.follow_bottom);

        // Scroll up so anchor-20 sits at the top edge of the viewport.
        let item = scroll.bounds_for_item(20).unwrap();
        let y = (scroll.bounds().top() - item.top()).clamp(-scroll.max_offset().y, px(0.0));
        view.update(cx, |_, cx| {
            scroll.set_offset(gpui_kit::point(scroll.offset().x, y));
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        let reading_top = scroll.bounds_for_item(20).unwrap().top() + scroll.offset().y;
        assert_eq!(reading_top, scroll.bounds().top());
        assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        assert!(view.read(cx).chat_state.reload_scroll_anchor.is_none());

        // Stop-hook reset re-reads the newest tail: oldest slides forward to 4000,
        // the rejected draft is gone, and the file grew.
        let reload_tail: Vec<ChatMessage> = reload_anchor_messages(60).into_iter().skip(40).collect();
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: reload_tail,
                    oldest_offset: Some(4000),
                    latest_offset: Some(6400),
                    has_more: true,
                    file_size: Some(6400),
                    file_mtime_ms: Some(1_700_000_100_000),
                    probe_sha256: Some("probe-after".into()),
                    todos: vec![],
                },
                cx,
            );
        });
        window.render_frame(cx);
        let ids: Vec<&str> = view
            .read(cx)
            .history
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids.len(), 60);
        assert_eq!(ids.first().copied(), Some("anchor-0"));
        assert_eq!(ids.last().copied(), Some("anchor-59"));
        assert!(!ids.contains(&"suppressed-draft"));
        {
            let key = CacheKey::new("local", AgentKind::Claude, "anchor-reload");
            let read = view.read(cx);
            let cached = read.history.chat_cache.get(&key).unwrap();
            assert_eq!(cached.oldest_offset, 0);
            assert!(!cached.has_more);
        }

        window.render_frame(cx);
        let anchored = scroll.bounds_for_item(20).unwrap().top() + scroll.offset().y;
        assert_eq!(anchored, reading_top);
        assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        assert!(view.read(cx).chat_state.scroll.scrolled_up);
        assert!(view.read(cx).chat_state.reload_scroll_anchor.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn history_reload_at_bottom_stays_pinned_to_bottom(cx: &mut TestAppContext) {
    use multibot_core::cache::{CacheKey, CachedSession};
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let source_path = "/tmp/anchor-bottom.jsonl";
        let session = SessionSummary {
            id: "anchor-bottom".into(),
            agent: AgentKind::Claude,
            source_path: source_path.into(),
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.history.chat_cache.put(
                CacheKey::new("local", session.agent, &session.id),
                CachedSession {
                    source_path: source_path.into(),
                    file_size: 4000,
                    file_mtime_ms: 1_699_999_000_000,
                    oldest_offset: 0,
                    consumed_offset: 4000,
                    probe_sha256: Some("probe-before".into()),
                    has_more: false,
                    messages: reload_anchor_messages(40),
                    ..Default::default()
                },
            );
            v.open_session_on_host("local".into(), session.clone(), false, cx);
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(view.read(cx).chat_state.scroll.follow_bottom);

        let reload_tail: Vec<ChatMessage> =
            reload_anchor_messages(42).into_iter().skip(10).collect();
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: reload_tail,
                    oldest_offset: Some(1000),
                    latest_offset: Some(4300),
                    has_more: true,
                    file_size: Some(4300),
                    file_mtime_ms: Some(1_700_000_100_000),
                    probe_sha256: Some("probe-after".into()),
                    todos: vec![],
                },
                cx,
            );
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(scroll.children_count(), 42);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(view.read(cx).chat_state.scroll.follow_bottom);
        assert!(view.read(cx).chat_state.reload_scroll_anchor.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn history_reload_restores_distance_from_bottom_when_anchored_message_is_removed(
    cx: &mut TestAppContext,
) {
    use multibot_core::cache::{CacheKey, CachedSession};
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let source_path = "/tmp/anchor-removed.jsonl";
        let session = SessionSummary {
            id: "anchor-removed".into(),
            agent: AgentKind::Claude,
            source_path: source_path.into(),
            ..Default::default()
        };
        let mut existing = reload_anchor_messages(30);
        existing.push(ChatMessage {
            id: "long-draft".into(),
            role: MessageRole::Assistant,
            text: "Stop-hook rejected draft\n\n".repeat(120),
            source_byte_range: Some((3000, 3200)),
            ..Default::default()
        });
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.history.chat_cache.put(
                CacheKey::new("local", session.agent, &session.id),
                CachedSession {
                    source_path: source_path.into(),
                    file_size: 3200,
                    file_mtime_ms: 1_699_999_000_000,
                    oldest_offset: 0,
                    consumed_offset: 3200,
                    probe_sha256: Some("probe-before".into()),
                    has_more: false,
                    messages: existing,
                    ..Default::default()
                },
            );
            v.open_session_on_host("local".into(), session.clone(), false, cx);
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        let draft = scroll.bounds_for_item(30).unwrap();
        let y = (scroll.bounds().top() - draft.top()).clamp(-scroll.max_offset().y, px(0.0));
        view.update(cx, |_, cx| {
            scroll.set_offset(gpui_kit::point(scroll.offset().x, y));
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        let fallback = scroll.max_offset().y + scroll.offset().y;
        assert!(fallback > px(48.0));

        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::History {
                    session_id: session.id.clone(),
                    messages: reload_anchor_messages(30),
                    oldest_offset: Some(0),
                    latest_offset: Some(3400),
                    has_more: false,
                    file_size: Some(3400),
                    file_mtime_ms: Some(1_700_000_100_000),
                    probe_sha256: Some("probe-after".into()),
                    todos: vec![],
                },
                cx,
            );
        });
        window.render_frame(cx);
        window.render_frame(cx);
        let expected = (-scroll.max_offset().y + fallback).clamp(-scroll.max_offset().y, px(0.0));
        assert_eq!(scroll.offset().y, expected);
        assert!(!view.read(cx).chat_state.scroll.follow_bottom);
        assert!(view.read(cx).chat_state.reload_scroll_anchor.is_none());
    })
    .unwrap();
}
