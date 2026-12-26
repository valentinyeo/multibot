use super::*;

#[gpui_kit::test]
fn lifecycle_each_view_keeps_workspace_and_favorites_splits(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{InboxSplit, SessionLifecycle};
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let workspace = view.update(cx, |v, cx| {
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("Project", None)
                .unwrap();
            let now = now_unix_ms();
            for i in 0..4 {
                let mut session =
                    make_session(&format!("view-{i}"), AgentKind::Claude, "View", false);
                let key = v.session_key_for(&session);
                let store = &mut v.sidebar_state.workspace_store;
                store.assign_session_workspace(&key, &workspace.id);
                store.toggle_favorite(&key);
                match i {
                    1 => store.archive_to_waiting_session(&key, now, &session),
                    2 => store.hibernate_session(&key, &session, Some(now + 60_000), None, true),
                    3 => {
                        store.dissolve_session(&key, now);
                        session.archived = true;
                        session.archive_kill_process = true;
                    }
                    _ => {}
                }
                v.connection.sessions.push(session);
            }
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
            workspace.id
        });
        for lifecycle in SessionLifecycle::ALL {
            view.update(cx, |v, cx| v.open_lifecycle_view(lifecycle, window, cx));
            window.render_frame(cx);
            assert!(window.find("inbox-tab-all").visible());
            assert!(window.find("inbox-split-favorites").visible());
            assert!(window.find("inbox-split-ws-0").visible());
            window.click("inbox-split-ws-0", cx);
            window.render_frame(cx);
            view.read_with(cx, |v, _| {
                assert_eq!(
                    v.inbox_state.active_split,
                    InboxSplit::Workspace(workspace.clone())
                );
                let rows = v.compute_inbox_rows(now_unix_ms());
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].workspace_id, workspace);
                assert!(rows[0].favorite);
            });
            if lifecycle == SessionLifecycle::Done {
                window.press("e", cx);
                window.render_frame(cx);
                assert!(view.read(cx).compute_inbox_rows(now_unix_ms()).is_empty());
            } else if lifecycle == SessionLifecycle::Active {
                window.press("h", cx);
                window.render_frame(cx);
                assert!(window.find("pal-reminder-0").visible());
                window.press("escape", cx);
                window.render_frame(cx);
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn lifecycle_single_chords_and_removed_leader_preserve_composer(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("go", AgentKind::Claude, "Go", false);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
            v.apply_pending_draft(window, cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.replace("draft", window, cx));
            let focus = v.inputs.prompt_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.render_frame(cx);
        for (chord, lifecycle) in [
            ("alt-shift-e", SessionLifecycle::Done),
            ("alt-shift-h", SessionLifecycle::Hibernated),
            ("alt-shift-d", SessionLifecycle::Dissolved),
        ] {
            view.update(cx, |v, cx| {
                v.set_main_surface(MainSurface::Chat);
                let focus = v.inputs.prompt_input.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            });
            window.render_frame(cx);
            window.press(chord, cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).inbox_state.lifecycle, lifecycle);
            assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "draft"
            );
            assert!(window.find("inbox-lifecycle-pill").visible());
            assert!(window.try_find("inbox-view-inbox").is_none());
            window.click("inbox-lifecycle-pill", cx);
            window.render_frame(cx);
            assert!(window.find("inbox-lifecycle-menu").visible());
            for id in [
                "inbox-view-inbox",
                "inbox-view-done",
                "inbox-view-hibernated",
                "inbox-view-dissolved",
            ] {
                assert!(window.find(id).visible());
            }
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("inbox-lifecycle-menu").is_none());
            assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        }
        view.update(cx, |v, cx| {
            v.set_main_surface(MainSurface::Chat);
            let focus = v.inputs.prompt_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.render_frame(cx);
        window.press("alt-g", cx);
        window.press("e", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "drafte"
        );
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.press("g", cx);
        window.render_frame(cx);
        window.press("e", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.lifecycle,
            SessionLifecycle::Active
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn lifecycle_done_hibernate_modes_peek_reply_and_timer(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let mut session = make_session("hidden", AgentKind::Claude, "Hidden", false);
            session.last_assistant_id = Some("reply-1".into());
            session.last_assistant_ms = Some(100);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
            let focus = v.inputs.prompt_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        window.render_frame(cx);
        window.press("alt-e", cx);
        window.press("alt-shift-e", cx);
        window.render_frame(cx);
        assert!(window.find("inbox-row-0").visible());
        window.click("inbox-row-0", cx);
        window.render_frame(cx);
        assert!(window.find("lifecycle-peek-banner").visible());
        view.read_with(cx, |v, _| {
            let s = v.selection.selected_session.as_ref().unwrap();
            let key = v.session_key_for(s);
            assert_eq!(
                v.sidebar_state
                    .workspace_store
                    .session_lifecycle(&key, s, now_unix_ms()),
                SessionLifecycle::Done
            );
            assert_eq!(
                v.sidebar_state
                    .workspace_store
                    .compute_sidebar_layout(
                        &v.sidebar_state.active_workspace_id,
                        &v.session_inputs(),
                        false,
                        now_unix_ms()
                    )
                    .total_visible_sessions(),
                0
            );
        });
        window.press("alt-z", cx);
        window.render_frame(cx);
        assert!(window.try_find("lifecycle-peek-banner").is_none());
        for wake in [false, true] {
            window.press("ctrl-h", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).palette_state.mode.wake_on_reply());
            if wake {
                window.press("tab", cx);
                window.render_frame(cx);
            }
            assert_eq!(view.read(cx).palette_state.mode.wake_on_reply(), wake);
            window.click("pal-reminder-0", cx);
            window.render_frame(cx);
            window.press("alt-shift-h", cx);
            window.render_frame(cx);
            assert!(window.find("inbox-row-0").visible());
            window.click("inbox-row-0", cx);
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                let mut s = v.selection.selected_session.clone().unwrap();
                let key = v.session_key_for(&s);
                assert_eq!(
                    v.sidebar_state
                        .workspace_store
                        .session_lifecycle(&key, &s, now_unix_ms()),
                    SessionLifecycle::Hibernated
                );
                s.last_assistant_id = Some(format!("reply-{wake}"));
                s.last_assistant_ms = Some(200);
                v.handle_bridge_event(
                    UiBridgeEvent::Server(ServerEvent::SessionUpdated { session: s.clone() }),
                    cx,
                );
                assert_eq!(
                    v.sidebar_state
                        .workspace_store
                        .session_lifecycle(&key, &s, now_unix_ms()),
                    if wake {
                        SessionLifecycle::Active
                    } else {
                        SessionLifecycle::Hibernated
                    }
                );
                if !wake {
                    assert!(
                        v.sidebar_state
                            .workspace_store
                            .wake_due_sessions(now_unix_ms() + 3_600_000)
                    );
                    v.sync_workspace_to_shared(cx);
                }
            });
            window.render_frame(cx);
        }
        view.update(cx, |v, cx| {
            let mut session = v.selection.selected_session.clone().unwrap();
            let key = v.session_key_for(&session);
            v.sidebar_state.workspace_store.archive_to_waiting_session(
                &key,
                now_unix_ms(),
                &session,
            );
            v.sync_workspace_to_shared(cx);
            session.last_assistant_id = Some("reply-after-reconnect".into());
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![session.clone()],
                }),
                cx,
            );
            assert_eq!(
                v.sidebar_state
                    .workspace_store
                    .session_lifecycle(&key, &session, now_unix_ms()),
                SessionLifecycle::Active
            );
            assert!(
                !cx.global::<SharedAppStore>()
                    .workspace_store
                    .waiting_sessions
                    .contains_key(&key)
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn lifecycle_dissolved_peek_keeps_workspace_and_reactivates_exact_history(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (tx, mut rx) = mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            let session = make_session("saved", AgentKind::Claude, "Saved", false);
            let key = v.session_key_for(&session);
            let workspace = v.sidebar_state.workspace_store.create_workspace("Saved workspace", None).unwrap();
            v.sidebar_state.workspace_store.assign_session_workspace(&key, &workspace.id);
            v.connection.sessions = vec![session.clone()];
            v.connection.daemon_tx = Some(tx);
            v.history.chat_cache.put(CacheKey::new("local", AgentKind::Claude, "saved"), CachedSession {
                source_path: session.source_path.clone(), messages: vec![ChatMessage {
                    id: "saved-reply".into(), role: MessageRole::Assistant, text: "Saved full history".into(), ..Default::default()
                }], ..Default::default()
            });
            v.select_session(session, cx);
            v.sync_sessions_to_shared(cx);
        });
        window.render_frame(cx);
        while rx.try_recv().is_ok() {}
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ArchiveSession { ref session_id, kill_process: true, .. }) if session_id == "saved"));
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::UnwatchSession { session_id: Some(ref id) }) if id == "saved"));
        window.press("alt-shift-d", cx);
        window.render_frame(cx);
        assert!(window.find("inbox-row-0").visible());
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ListLifecycleSessions { limit: Some(500) })));
        window.click("inbox-row-0", cx);
        window.render_frame(cx);
        assert!(window.find("move-chat-to-inbox").visible());
        view.read_with(cx, |v, _| {
            let session = v.selection.selected_session.as_ref().unwrap();
            let key = v.session_key_for(session);
            assert_eq!(v.history.messages[0].text, "Saved full history");
            let serialized = serde_json::to_string(&v.sidebar_state.workspace_store).unwrap();
            let restored: multibot_core::workspaces::WorkspaceStore = serde_json::from_str(&serialized).unwrap();
            assert_eq!(restored.session_lifecycle(&key, session, now_unix_ms()), SessionLifecycle::Dissolved);
            assert_eq!(restored.workspace_by_id(&restored.effective_workspace_id(&key)).unwrap().name, "Saved workspace");
        });
        while let Ok(request) = rx.try_recv() {
            assert!(matches!(request, ClientRequest::ReadHistory { .. }), "peek must only read history, got {request:?}");
        }
        view.update(cx, |v, _| {
            let session = v.selection.selected_session.as_ref().unwrap();
            let key = ChatOutbox::session_key("local", session.agent, &session.id);
            v.outbox.shared_chat_outbox.lock().unwrap().outbox.enqueue(&key, "queued before dissolve", now_unix_ms()).unwrap();
            assert_eq!(v.flush_outbox_for_host("local"), 0);
        });
        assert!(rx.try_recv().is_err());
        window.click("move-chat-to-inbox", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::UnarchiveSession { ref session_id }) if session_id == "saved"));
        assert!(!view.read(cx).selection.selected_session.as_ref().unwrap().archived);
        window.press("ctrl-shift-w", cx);
        window.press("ctrl-shift-t", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).selection.selected_session.as_ref().unwrap().id, "saved");
        assert!(!view.read(cx).selection.selected_session.as_ref().unwrap().archived);
        assert_eq!(view.read(cx).history.messages[0].text, "Saved full history");
        while rx.try_recv().is_ok() {}
        window.press("ctrl-shift-w", cx);
        window.press("alt-shift-d", cx);
        window.render_frame(cx);
        window.click("inbox-row-0", cx);
        window.render_frame(cx);
        while rx.try_recv().is_ok() {}
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| { input.set_value("Continue saved chat", window, cx); input.focus(window, cx); });
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::UnarchiveSession { ref session_id }) if session_id == "saved"));
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { ref session_id, ref text, .. }) if session_id == "saved" && text == "queued before dissolve"));
        view.update(cx, |v, cx| {
            for working in [true, false] {
                let mut session = v.selection.selected_session.clone().unwrap();
                session.working = working;
                v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }), cx);
            }
        });
        view.update(cx, |v, cx| v.handle_bridge_event(UiBridgeEvent::Server(ServerEvent::HistoryAppend {
            session_id: "saved".into(), messages: vec![], latest_offset: None,
            working: Some(false), todos: vec![], probe_sha256: None,
        }), cx));
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { ref session_id, ref text, .. }) if session_id == "saved" && text == "Continue saved chat"));
        assert!(!view.read(cx).selection.selected_session.as_ref().unwrap().archived);

        view.update(cx, |v, cx| {
            let session = v.selection.selected_session.clone().unwrap();
            let key = v.session_key_for(&session);
            v.dissolve_session_key(&key, cx);
            let (host, session) = v.host_for_session_key(&key).unwrap();
            v.open_session_on_host(host, session, true, cx);
            while rx.try_recv().is_ok() {}
            v.chat_state.failed_sends.insert("retry-saved".into(), FailedSend {
                message_id: "retry-saved".into(), text: "Retry saved chat".into(), reason: "offline".into(),
                skipped: None,
            });
            assert!(v.retry_failed_send("retry-saved", cx));
            assert!(!v.selection.selected_session.as_ref().unwrap().archived);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::UnarchiveSession { ref session_id }) if session_id == "saved"));
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendPrompt { ref session_id, ref text, .. }) if session_id == "saved" && text == "Retry saved chat"));
        });
    }).unwrap();
}

#[gpui_kit::test]
fn reminder_and_snooze_shortcuts_presets_and_woken_inbox_row(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let key = view.update(cx, |v, cx| {
            let session = make_session("reminder", AgentKind::Claude, "Follow up", false);
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.sync_sessions_to_shared(cx);
            cx.notify();
            v.session_key_for(&v.connection.sessions[0])
        });
        window.render_frame(cx);
        window.press("ctrl-h", cx);
        window.render_frame(cx);
        assert!(window.find("pal-reminder-0").visible());
        window.click("pal-reminder-0", cx);
        window.render_frame(cx);
        view.read_with(cx, |v, cx| {
            assert!(
                v.sidebar_state.workspace_store.session_meta[&key]
                    .remind_at_ms
                    .unwrap()
                    > now_unix_ms()
            );
            assert!(cx.global::<SharedAppStore>().reminder_timer.is_some());
        });
        view.update(cx, |v, cx| {
            assert!(v.selection.selected_session.is_none());
            v.select_session(v.connection.sessions[0].clone(), cx);
        });
        window.press("alt-h", cx);
        window.render_frame(cx);
        window.click("pal-reminder-4", cx);
        window.render_frame(cx);
        assert!(cx.global::<SharedAppStore>().reminder_deadline_ms.is_none());

        window.press("ctrl-shift-y", cx);
        window.render_frame(cx);
        window.click("pal-reminder-0", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .visible_workspaces(now_unix_ms())
                .is_empty()
        );
        view.update(cx, |v, cx| {
            let ws = v.sidebar_state.workspace_store.effective_workspace_id(&key);
            v.set_workspace_snooze(&ws, None, cx);
            v.sidebar_state.workspace_store.set_reminder(
                &key,
                Some(now_unix_ms() - 1),
                Some("Follow up"),
            );
            v.main_surface = MainSurface::Inbox;
            v.inbox_state.select_all_split();
            v.sync_workspace_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
        // A woken chat is a plain Inbox row: no Dismiss pill, and waking is not unread.
        assert!(window.find("inbox-row-0").visible());
        assert!(window.try_find("dismiss-reminder-0").is_none());
        view.update(cx, |v, cx| {
            v.sidebar_state.unread_only = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("inbox-row-0").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_closes_when_the_inbox_replaces_the_chat(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).computer.is_open());

        window.press("alt-i", cx);
        window.render_frame(cx);
        // The Inbox does not render the chat column, so the pane and its backend go.
        assert!(!view.read(cx).computer.is_open());
        assert_eq!(view.read(cx).computer.backend_handle_count(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn opens_command_palette_and_inbox_and_shortcuts(cx: &mut TestAppContext) {
    let handle = open_test_view(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        window.click("pal-cmd-inbox", cx);
        window.render_frame(cx);
        // Minimal Inbox: only non-empty split pills render, so a `0`-session Favorites
        // split is hidden and `All` stays clickable
        assert!(
            window.try_find("inbox-split-favorites").is_none(),
            "0-session Favorites split must be hidden from the Inbox split bar"
        );
        window.click("inbox-tab-all", cx);
        window.render_frame(cx);
        assert!(window.try_find("inbox-tab-all").is_some());
        window.press("f1", cx);
        window.render_frame(cx);
        window.click("close-shortcuts", cx);
        window.render_frame(cx);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn global_shortcuts_survive_unmounted_child_focus_transitions_and_inbox_buttons_focus_inbox(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let sess = SessionSummary {
        id: "focus-s1".into(),
        agent: AgentKind::Claude,
        title: "Focus Test".into(),
        ..Default::default()
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.select_session(sess.clone(), cx);
        });
        window.render_frame(cx);

        // 1. Alt+I -> Esc -> Ctrl+K (leaving Inbox must not strand focus on unmounted inbox-root)
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after leaving Inbox with Escape"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // 2. Focus prompt_input -> Ctrl+, (Settings) -> Ctrl+, (back to Chat) -> focus host_input -> Esc -> Ctrl+K
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |inp, cx| inp.focus(window, cx));
        });
        window.render_frame(cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).main_surface,
            MainSurface::Chat,
            "Ctrl+, must close Settings even when opened from focused prompt_input"
        );

        // Also verify leaving Settings while host_input is focused preserves global shortcuts
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs
                .host_input
                .update(cx, |inp, cx| inp.focus(window, cx));
        });
        window.render_frame(cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after closing Settings with focused host_input"
        );
        window.press("escape", cx);
        window.render_frame(cx);

        // Same for the local projects folder field on the same tab.
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs
                .local_projects_dir_input
                .update(cx, |inp, cx| inp.focus(window, cx));
        });
        window.render_frame(cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);

        // 3. F2 -> Esc -> Ctrl+Shift+B (collapse sidebar) -> Ctrl+K
        window.press("f2", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(view.read(cx).sidebar_state.rename.is_none());
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after collapsing Sidebar while sidebar focus_handle was focused"
        );
        window.press("escape", cx);
        window.render_frame(cx);

        // Restore Open sidebar and test clicking #sidebar-inbox-btn focuses Inbox cleanly
        view.update(cx, |v, cx| {
            v.sidebar_state.mode = SidebarMode::Open;
            v.main_surface = MainSurface::Chat;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "clicking #sidebar-inbox-btn must focus inbox-root"
        );

        // Minimal Inbox hides the whole header: leave with Ctrl+Shift+I and re-enter with Alt+I
        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Alt+I must focus inbox-root"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_modal_dismissal_and_palette_commands_restore_inbox_focus(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut s1 = make_session("inb-s1", AgentKind::Claude, "Inbox Alpha", false);
    s1.updated_at_ms = 2_000_000_000_000;
    s1.last_assistant_id = Some("a1".into());
    let mut s2 = make_session("inb-s2", AgentKind::Codex, "Inbox Beta", false);
    s2.updated_at_ms = 1_900_000_000_000;
    s2.last_assistant_id = Some("a2".into());

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.select_session(s1.clone(), cx);
            let now = now_unix_ms();
            let k1 = v.session_key_for(&s1);
            let k2 = v.session_key_for(&s2);
            // Mark both sessions as frequent AND unread so Frequent split & Unread-Only both have >=2 rows.
            v.sidebar_state.workspace_store.record_session_input(&k1, now);
            v.sidebar_state.workspace_store.record_session_input(&k2, now);
            v.sidebar_state.workspace_store.toggle_session_unread(&k1, &s1);
            v.sidebar_state.workspace_store.toggle_session_unread(&k2, &s2);
            window.focus(&v.focus.root_focus_handle, cx);
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Alt+I -> Ctrl+K -> Escape -> j advances row, Tab advances split, q closes Inbox
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);

        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must advance inbox_state.selected_row after Alt+I -> Ctrl+K -> Escape"
        );

        let split_before = view.read(cx).inbox_state.active_split.clone();
        window.press("tab", cx);
        window.render_frame(cx);
        assert_ne!(
            view.read(cx).inbox_state.active_split,
            split_before,
            "Tab must advance active_split after Alt+I -> Ctrl+K -> Escape"
        );

        window.press("q", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).main_surface,
            MainSurface::Chat,
            "q must close Inbox after Alt+I -> Ctrl+K -> Escape"
        );

        // 2. Alt+I -> F1 -> Escape -> j advances row (and F1 -> Shift+Tab -> F1 -> j)
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        view.update(cx, |v, cx| {
            v.inbox_state.select_all_split();
            v.inbox_state.selected_row = 0;
            cx.notify();
        });
        window.render_frame(cx);

        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);

        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must advance inbox_state.selected_row after Alt+I -> F1 -> Escape"
        );

        // F1 -> Shift+Tab (focuses close-shortcuts) -> F1 -> j
        view.update(cx, |v, cx| {
            v.inbox_state.selected_row = 0;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("f1", cx);
        window.render_frame(cx);
        window.press("shift-tab", cx);
        window.render_frame(cx);
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must advance inbox_state.selected_row after Alt+I -> F1 -> Shift+Tab -> F1"
        );

        // 3a. Alt+I -> Ctrl+K -> execute non-surface-changing command ("Copy Chat ID") -> j advances row
        view.update(cx, |v, cx| {
            v.inbox_state.selected_row = 0;
            v.notice = None;
            cx.notify();
        });
        window.render_frame(cx);

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        view.update(cx, |v, cx| {
            v.inputs.palette_input
                .update(cx, |inp, cx| inp.set_value("Copy Chat ID", window, cx));
            v.palette_state.selected_index = 0;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx)
                .notice
                .as_deref()
                .is_some_and(|n| n.starts_with("Session ID:")),
            "Expected Copy Chat ID command to execute, got notice={:?}",
            view.read(cx).notice
        );
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must advance inbox_state.selected_row after executing Copy Chat ID from Inbox palette"
        );

        // 3b. Alt+I -> Ctrl+K -> execute "Toggle Unread Only" -> j advances row
        view.update(cx, |v, cx| {
            v.inbox_state.selected_row = 0;
            v.sidebar_state.unread_only = false;
            cx.notify();
        });
        window.render_frame(cx);

        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        view.update(cx, |v, cx| {
            v.inputs.palette_input.update(cx, |inp, cx| {
                inp.set_value("Toggle Unread-Only Filter", window, cx)
            });
            v.palette_state.selected_index = 0;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx).sidebar_state.unread_only,
            "Expected Toggle Unread Only command to flip unread_only=true"
        );
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must advance inbox_state.selected_row after executing Toggle Unread Only from Inbox palette"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round5_chat_overlays_do_not_block_inbox_nav_or_swallow_esc_on_inbox_and_settings(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let s1 = make_session("r5-c1", AgentKind::Claude, "Alpha Chat", false);
    let s2 = make_session("r5-c2", AgentKind::Codex, "Beta Chat", false);
    let s3 = make_session("r5-c3", AgentKind::Antigravity, "Gamma Chat", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone(), s3.clone()];
            // Keep Favorites non-empty so the Inbox bar has a second visible split to cycle
            let k1 = v.session_key_for(&s1);
            v.sidebar_state.workspace_store.toggle_favorite(&k1);
            v.selection.selected_session = Some(s1.clone());
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::User,
                    text: "hello world".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::Assistant,
                    text: "find me in chat".into(),
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);

        // 1. In Chat, open Find via real Ctrl+F, plus set reply_quote and slash_picker
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        view.update(cx, |v, cx| {
            v.chat_state.reply_quote = Some(crate::chat_view::ReplyQuote {
                message_id: "m1".into(),
                preview: "find me".into(),
                full_text: "find me in chat".into(),
            });
            v.slash_picker_state.open_browser(AgentKind::Claude, "", 0);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        assert!(view.read(cx).chat_state.reply_quote.is_some());
        assert!(view.read(cx).slash_picker_state.is_open());

        // 2. Switch to Inbox via real Alt+I
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);

        // 3. Verify j / k navigation works immediately on Inbox despite unmounted Chat overlays
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must advance Inbox selection even when unmounted Chat overlays are set"
        );
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            0,
            "k must move Inbox selection back up"
        );

        // 4. Verify Tab cycles Inbox splits immediately
        let split_before = view.read(cx).inbox_state.active_split.clone();
        window.press("tab", cx);
        window.render_frame(cx);
        assert_ne!(
            view.read(cx).inbox_state.active_split,
            split_before,
            "Tab must cycle Inbox split despite unmounted Chat overlays"
        );

        // 5. Verify Ctrl+F + typing filters Inbox, 1st Esc clears Inbox filter (NOT unmounted Chat flags),
        //    and 2nd Esc exits Inbox back to Chat (NOT silently swallowing Esc on unmounted Chat flags)
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.filter_focused);
        window.press("b", cx);
        window.press("e", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.filter_query,
            "be",
            "Typing into focused Inbox filter must work with unmounted Chat overlays set"
        );

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).inbox_state.filter_query.is_empty()
                && !view.read(cx).inbox_state.filter_focused,
            "1st Esc on Inbox must clear Inbox filter"
        );
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            view.read(cx).chat_state.find_open
                && view.read(cx).chat_state.reply_quote.is_some()
                && view.read(cx).slash_picker_state.is_open(),
            "Unmounted Chat overlays must NOT have been silently consumed by Esc on Inbox"
        );

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).main_surface,
            MainSurface::Chat,
            "2nd Esc on Inbox must return cleanly to Chat"
        );
        assert!(
            view.read(cx).chat_state.find_open
                && view.read(cx).chat_state.reply_quote.is_some()
                && view.read(cx).slash_picker_state.is_open(),
            "Unmounted Chat overlays must remain intact until returning to Chat"
        );

        // 6. From Chat with Find/reply_quote/slash_picker open, Ctrl+, opens Settings and
        //    a SINGLE Esc returns cleanly from Settings to Chat.
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).main_surface,
            MainSurface::Chat,
            "Single Esc on Settings must return to Chat rather than swallowing unmounted Chat flags"
        );
        assert!(view.read(cx).chat_state.find_open);
        assert!(view.read(cx).chat_state.reply_quote.is_some());
        assert!(view.read(cx).slash_picker_state.is_open());
    })
    .unwrap();
}

#[gpui_kit::test]
fn test_round7_minimal_inbox_hides_sidebar_and_restores_it_on_leave(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);

    let mut s1 = make_session("r7-inb-1", AgentKind::Claude, "Alpha", false);
    s1.updated_at_ms = 30_000;
    s1.last_assistant_id = Some("a1".into());
    let mut s2 = make_session("r7-inb-2", AgentKind::Codex, "Beta", false);
    s2.updated_at_ms = 20_000;
    s2.last_assistant_id = Some("a2".into());

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let work_id = v
                .sidebar_state
                .workspace_store
                .create_workspace("Work", None)
                .expect("Work workspace must be created")
                .id;
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            // One session in `Work` keeps that split non-empty (0-count splits are hidden)
            let k2 = v.session_key_for(&s2);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&k2, &work_id);
            v.selection.selected_session = Some(s1.clone());
            v.sidebar_state.mode = SidebarMode::Open;
            v.settings.sidebar_mode = SidebarMode::Open;
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window.try_find("sidebar-open").is_some(),
            "Chat must render the Open sidebar"
        );

        // --- Alt+I hides the sidebar and the whole floating header, without mutating
        //     the stored sidebar preference ---
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(
            window.try_find("sidebar-open").is_none(),
            "Minimal Inbox must NOT render #sidebar-open"
        );
        assert!(
            window.try_find("sidebar-rail").is_none(),
            "Minimal Inbox must NOT render the collapsed sidebar rail"
        );
        assert!(!view.read(cx).sidebar_rendered());
        assert!(
            view.read(cx).sidebar_state.mode == SidebarMode::Open,
            "Hiding the sidebar in Inbox must NOT mutate the user's sidebar preference"
        );
        assert!(
            view.read(cx).settings.sidebar_mode == SidebarMode::Open,
            "Hiding the sidebar in Inbox must NOT mutate the persisted sidebar_mode"
        );
        for removed in ["header-title-pill", "toggle-inbox", "chat-menu"] {
            assert!(
                window.try_find(removed).is_none(),
                "Minimal Inbox must not render {removed}"
            );
        }

        // Keyboard navigation stays intact: j / k / Tab / Shift+Tab
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 1);
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        let split_before_tab = view.read(cx).inbox_state.active_split.clone();
        window.press("tab", cx);
        window.render_frame(cx);
        assert_ne!(
            view.read(cx).inbox_state.active_split,
            split_before_tab,
            "Tab must cycle Inbox splits in the minimal layout"
        );
        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.active_split, split_before_tab);

        // Enter still opens the selected row
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .map(|s| s.id.as_str()),
            Some("r7-inb-1"),
            "Enter must open the selected Inbox row"
        );
        assert!(
            window.try_find("sidebar-open").is_some(),
            "Leaving Inbox must restore the previous sidebar visibility"
        );
        assert!(view.read(cx).sidebar_rendered());

        // Alt+I again, Esc leaves Inbox and restores the sidebar
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(window.try_find("sidebar-open").is_none());
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(
            window.try_find("sidebar-open").is_some(),
            "Esc must restore the previous sidebar visibility"
        );

        // A Collapsed preference is restored as Collapsed, not Open
        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("sidebar-rail").is_some());
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(window.try_find("sidebar-rail").is_none());
        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(
            window.try_find("sidebar-rail").is_some(),
            "Leaving Inbox must restore the Collapsed sidebar rail"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_lifecycle_dropdown_counts_selection_dismissal_and_narrow_layout(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            gpui_kit::point(px(0.0), px(0.0)),
            size(px(520.0), px(700.0)),
        ))),
        ..Default::default()
    };
    let (handle, view) = open_test_view_with_settings(cx, MultibotSettings::default(), options);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.mode = SidebarMode::Hidden;
            v.settings.sidebar_mode = SidebarMode::Hidden;
            let now = now_unix_ms();
            for i in 0..4 {
                let mut session =
                    make_session(&format!("pill-{i}"), AgentKind::Claude, "Pill", false);
                let key = v.session_key_for(&session);
                match i {
                    1 => v
                        .sidebar_state
                        .workspace_store
                        .archive_to_waiting_session(&key, now, &session),
                    2 => v.sidebar_state.workspace_store.hibernate_session(
                        &key,
                        &session,
                        Some(now + 60_000),
                        None,
                        true,
                    ),
                    3 => {
                        v.sidebar_state.workspace_store.dissolve_session(&key, now);
                        session.archived = true;
                        session.archive_kill_process = true;
                    }
                    _ => {}
                }
                v.connection.sessions.push(session);
            }
            v.sync_sessions_to_shared(cx);
            v.sync_workspace_to_shared(cx);
            v.open_lifecycle_view(SessionLifecycle::Active, window, cx);
        });
        window.render_frame(cx);
        assert!(window.find("inbox-lifecycle-pill").visible());
        assert!(window.try_find("inbox-view-inbox").is_none());
        assert!(
            window.find("inbox-tab-all").bounds().right()
                <= window.find("inbox-lifecycle-pill").bounds().left()
        );
        for lifecycle in SessionLifecycle::ALL {
            window.click("inbox-lifecycle-pill", cx);
            window.render_frame(cx);
            assert!(window.find("inbox-lifecycle-menu").visible());
            for option in SessionLifecycle::ALL {
                let id = format!("inbox-view-{}", option.label().to_lowercase());
                let path = window
                    .find(gpui_kit::SharedString::from(id))
                    .path()
                    .to_vec();
                let expected = format!("{}  1", option.label());
                assert!(
                    gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|text| {
                            text.visible()
                                && text.path().starts_with(&path)
                                && text.text() == expected
                        })
                );
            }
            let id = format!("inbox-view-{}", lifecycle.label().to_lowercase());
            window.click(gpui_kit::SharedString::from(id), cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).inbox_state.lifecycle, lifecycle);
            assert!(window.try_find("inbox-lifecycle-menu").is_none());
        }
        window.click("inbox-lifecycle-pill", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("inbox-lifecycle-menu").is_none());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.click("inbox-lifecycle-pill", cx);
        window.render_frame(cx);
        window.click("inbox-tab-all", cx);
        window.render_frame(cx);
        assert!(window.try_find("inbox-lifecycle-menu").is_none());
        window.click("inbox-lifecycle-pill", cx);
        window.render_frame(cx);
        view.update(cx, |v, _| v.set_main_surface(MainSurface::Chat));
        assert!(!view.read(cx).inbox_state.lifecycle_menu_open);
    })
    .unwrap();
}

#[gpui_kit::test]
fn lifecycle_open_refreshes_hosts_and_dissolved_survives_watch_refresh(cx: &mut TestAppContext) {
    use multibot_core::workspaces::SessionLifecycle;
    use multibot_proto::ClientRequest;
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel();
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.host_txs.insert("host-a".into(), tx_a);
            v.connection.host_txs.insert("host-b".into(), tx_b);
            let mut dissolved =
                make_session("dissolved-watch", AgentKind::Claude, "Saved chat", false);
            dissolved.archived = true;
            dissolved.archive_kill_process = true;
            let live = make_session("live-watch", AgentKind::Claude, "Live chat", false);
            v.connection.sessions = vec![live.clone(), dissolved.clone()];
            v.sync_sessions_to_shared(cx);
            for lifecycle in [SessionLifecycle::Dissolved, SessionLifecycle::Done] {
                v.open_lifecycle_view(lifecycle, window, cx);
                for rx in [&mut rx_a, &mut rx_b] {
                    assert!(matches!(
                        rx.try_recv(),
                        Ok(ClientRequest::ListLifecycleSessions { limit: Some(500) })
                    ));
                }
            }
            v.open_lifecycle_view(SessionLifecycle::Dissolved, window, cx);
            assert_eq!(v.compute_inbox_rows(now_unix_ms()).len(), 1);
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::Sessions {
                    sessions: vec![live, dissolved],
                }),
                cx,
            );
            let rows = v.compute_inbox_rows(now_unix_ms());
            assert_eq!(rows.len(), 1);
            v.open_lifecycle_view(SessionLifecycle::Active, window, cx);
            let rows = v.compute_inbox_rows(now_unix_ms());
            assert_eq!(rows.len(), 1);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_surface_switch_closes_and_resets_submode(cx: &mut TestAppContext) {
    use crate::palette::PaletteMode;
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.set_main_surface(MainSurface::Chat);
            v.open_palette(window, cx);
            v.palette_state.mode = PaletteMode::ServerShells;
            v.set_main_surface(MainSurface::Inbox);
            assert_eq!(v.active_modal, ActiveModal::None);
            assert_eq!(v.palette_state.mode, PaletteMode::Global);
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::Global);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
    })
    .unwrap();
}

#[gpui_kit::test]
fn every_inbox_entry_lands_on_first_visible_split_in_user_order(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{InboxSplit, SessionLifecycle};
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        // User order: Empty Shelf (0 sessions, hidden), Alpha (2 sessions), then the system
        // views. The first visible split is Alpha, not `All`.
        let alpha = view.update(cx, |v, cx| {
            let sessions = [
                make_session("first-a1", AgentKind::Claude, "Alpha One", false),
                make_session("first-a2", AgentKind::Codex, "Alpha Two", false),
                make_session("first-g1", AgentKind::Claude, "General One", false),
            ];
            let keys: Vec<String> = sessions.iter().map(|s| v.session_key_for(s)).collect();
            v.connection.sessions = sessions.to_vec();
            let now = now_unix_ms();
            let store = &mut v.sidebar_state.workspace_store;
            let alpha = store.create_workspace("Alpha", None).unwrap().id;
            let empty = store.create_workspace("Empty Shelf", None).unwrap().id;
            store.assign_session_workspace(&keys[0], &alpha);
            store.assign_session_workspace(&keys[1], &alpha);
            store.move_ordered_workspace_to(&alpha, 0, now);
            store.move_ordered_workspace_to(&empty, 0, now);
            v.main_surface = MainSurface::Chat;
            cx.notify();
            alpha
        });
        window.render_frame(cx);
        let alpha_split = InboxSplit::Workspace(alpha);
        let assert_first_split = |view: &Entity<MultibotView>, cx: &mut App, step: &str| {
            let v = view.read(cx);
            assert_eq!(v.main_surface, MainSurface::Inbox, "{step}");
            assert_eq!(v.inbox_state.lifecycle, SessionLifecycle::Active, "{step}");
            assert_eq!(v.inbox_state.active_split, alpha_split, "{step}");
            assert_eq!(v.inbox_state.selected_row, 0, "{step}");
            assert_eq!(
                v.inbox_visible_splits(now_unix_ms()).first(),
                Some(&alpha_split),
                "{step}: the empty first split stays hidden"
            );
        };

        // 1. Alt+I from Chat lands on Alpha, skipping the hidden empty split
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_first_split(&view, cx, "Alt+I from Chat");
        assert!(
            view.read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Alt+I must focus inbox-root"
        );

        // 2. Tab to a later split, move down, Alt+I jumps back to Alpha row 0
        window.press("tab", cx);
        window.render_frame(cx);
        assert_ne!(view.read(cx).inbox_state.active_split, alpha_split);
        window.press("j", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.selected_row > 0);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_first_split(&view, cx, "Alt+I from a later split");

        // 3. From the Done view (Alt+Shift+E), Alt+I returns to Active Inbox on Alpha
        window.press("alt-shift-e", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.lifecycle, SessionLifecycle::Done);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_first_split(&view, cx, "Alt+I from Done");

        // 4. Ctrl+Shift+I out and back in lands on Alpha again
        window.press("tab", cx);
        window.render_frame(cx);
        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        window.press("ctrl-shift-i", cx);
        window.render_frame(cx);
        assert_first_split(&view, cx, "Ctrl+Shift+I from Chat");

        // 5. Ctrl+K -> Inbox from a later split lands on Alpha
        window.press("tab", cx);
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        window.click("pal-cmd-inbox", cx);
        window.render_frame(cx);
        assert_first_split(&view, cx, "Ctrl+K -> Inbox");
    })
    .unwrap();
}

#[gpui_kit::test]
fn alt_i_lands_on_all_when_all_is_first_visible_split(cx: &mut TestAppContext) {
    use multibot_core::workspaces::InboxSplit;
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        // Default order with an empty Frequent split: `All` is the first visible split
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![
                make_session("all-1", AgentKind::Claude, "All One", false),
                make_session("all-2", AgentKind::Codex, "All Two", false),
            ];
            cx.notify();
        });
        window.render_frame(cx);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.active_split, InboxSplit::All);
    })
    .unwrap();
}
