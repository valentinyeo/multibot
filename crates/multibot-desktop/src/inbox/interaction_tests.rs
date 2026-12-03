use super::*;

#[gpui_kit::test]
fn inbox_is_flat_and_recency_sorted_even_with_attention_signals(cx: &mut TestAppContext) {
    use multibot_proto::{EscalationSignal, TurnOrigin};
    let (handle, view) = super::layout::render_inbox_rows(
        cx,
        &[
            ("routine", "Routine", 0),
            ("human", "Human reply", 1000),
            ("notify", "Escalated", 2000),
            ("approval", "Approval", 3000),
        ],
        |v| {
            v.connection.sessions[1].needs_attention = true;
            v.connection.sessions[2].last_turn_origin = TurnOrigin::CrossSession;
            v.connection.sessions[2].escalation = Some(EscalationSignal::Notify);
            v.connection.sessions[3].waiting_for_permission = true;
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(
            inbox_row_ids(&view, cx),
            ["routine", "human", "notify", "approval"]
        );
        assert!(window.try_find("inbox-needs-you").is_none());
        assert!(window.try_find("inbox-everything-else").is_none());
        assert!(window.try_find("inbox-refresh-pill").is_none());
        assert!(!has_text(window, "Needs You"));
        assert!(!has_text(window, "Everything Else"));
        window.press("alt-j", cx);
        window.press("alt-j", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 2);
        window.press("e", cx);
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["routine", "human", "approval"]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_has_no_attention_sections_in_night_and_day(cx: &mut TestAppContext) {
    let (handle, view) = super::layout::render_inbox_rows(cx, &[("routine", "Routine", 0)], |_| {});
    cx.update_window(handle, |_, window, cx| {
        for preference in [
            multibot_core::ThemePreference::Night,
            multibot_core::ThemePreference::Day,
        ] {
            crate::theme::apply_theme_preference(preference, gpui_kit::WindowAppearance::Dark, cx);
            window.render_frame(cx);
            assert!(window.try_find("inbox-needs-you").is_none());
            assert!(window.try_find("inbox-everything-else").is_none());
            view.update(cx, |v, cx| {
                v.connection.sessions[0].waiting_for_permission = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("inbox-needs-you").is_none());
            assert!(window.try_find("inbox-everything-else").is_none());
            view.update(cx, |v, cx| {
                v.connection.sessions[0].waiting_for_permission = false;
                cx.notify();
            });
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn renders_minimal_inbox_without_header_or_filter_chips_and_opens_clicked_row(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let (handle, view): (gpui_kit::AnyWindowHandle, Entity<MultibotView>) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.main_surface = MainSurface::Inbox;
            v.connection.sessions = vec![
                SessionSummary {
                    id: "c1".into(),
                    agent: AgentKind::Claude,
                    title: "Claude Deploy".into(),
                    cwd: Some("/srv/app".into()),
                    source_path: "/tmp/c1.jsonl".into(),
                    updated_at_ms: 9_000,
                    needs_attention: true,
                    last_assistant_preview: Some("Ready to ship".into()),
                    ..Default::default()
                },
                SessionSummary {
                    id: "x1".into(),
                    agent: AgentKind::Codex,
                    title: "Codex Refactor".into(),
                    cwd: Some("/srv/api".into()),
                    source_path: "/tmp/x1.jsonl".into(),
                    updated_at_ms: 8_000,
                    ..Default::default()
                },
            ];
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            // Favorites and Frequent each hold one session so their pills render
            v.sidebar_state.workspace_store.toggle_favorite(&k1);
            v.sidebar_state
                .workspace_store
                .record_session_input(&k1, now_unix_ms());
            cx.notify();
        });
        window.render_frame(cx);

        // Minimal Inbox: workspace splits stay, nothing else; the search bar is on demand
        window.click("inbox-split-frequent", cx);
        window.render_frame(cx);
        window.click("inbox-split-favorites", cx);
        window.render_frame(cx);
        window.click("inbox-tab-all", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("inbox-filter-input").is_none(),
            "Inbox must start with the search bar hidden"
        );
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("inbox-filter-input").is_some(),
            "Ctrl+F must mount the Inbox search bar"
        );
        for removed in [
            "inbox-tab-claude",
            "inbox-tab-agy",
            "inbox-tab-codex",
            "inbox-unread-only-pill",
            "header-title-pill",
            "toggle-inbox",
            "chat-menu",
        ] {
            assert!(
                window.try_find(removed).is_none(),
                "Minimal Inbox must not render {removed}"
            );
        }

        // Click first row -> switches to Chat with c1 selected
        window.click("inbox-row-0", cx);
        window.render_frame(cx);

        let (surface, sel_id) = view.read_with(cx, |v, _| {
            (
                v.main_surface,
                v.selection.selected_session.as_ref().map(|s| s.id.clone()),
            )
        });
        assert_eq!(surface, MainSurface::Chat);
        assert_eq!(sel_id.as_deref(), Some("c1"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn minimal_inbox_keeps_keyboard_navigation_and_esc_close(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
        crate::state::SharedAppStore::init(cx, multibot_core::MultibotSettings::default());
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let (handle, view): (gpui_kit::AnyWindowHandle, Entity<MultibotView>) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });

    let now = now_unix_ms();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![
                SessionSummary {
                    id: "kb-1".into(),
                    agent: AgentKind::Claude,
                    title: "Keyboard One".into(),
                    updated_at_ms: now - 2_000,
                    ..Default::default()
                },
                SessionSummary {
                    id: "kb-2".into(),
                    agent: AgentKind::Codex,
                    title: "Keyboard Two".into(),
                    updated_at_ms: now - 1_000,
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);

        // Alt+I opens the Inbox on the All split with the first row selected
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert_eq!(view.read(cx).inbox_state.active_split, InboxSplit::All);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);

        // The search bar starts hidden; Ctrl+F opens and focuses it
        assert!(!view.read(cx).inbox_state.inbox_search_open);
        assert!(
            window.try_find("inbox-filter-input").is_none(),
            "Inbox must open with the search bar hidden"
        );
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.inbox_search_open);
        assert!(view.read(cx).inbox_state.filter_focused);
        assert!(
            window.try_find("inbox-filter-input").is_some(),
            "Ctrl+F must mount the Inbox search bar"
        );

        // Multi-word query "two k" matches "Keyboard Two" via token matching, not "Keyboard One"
        for ch in ["t", "w", "o"] {
            window.press(ch, cx);
        }
        window.press("space", cx);
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.filter_query, "two k");
        let rows = view.read(cx).compute_inbox_rows(now_unix_ms());
        assert_eq!(
            rows.iter()
                .map(|r| r.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["kb-2"],
            "multi-word query must match `Keyboard Two` only"
        );

        // 1st Esc clears the query and hides the bar but keeps Inbox open
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(!view.read(cx).inbox_state.inbox_search_open);
        assert!(!view.read(cx).inbox_state.filter_focused);
        assert!(view.read(cx).inbox_state.filter_query.is_empty());
        assert!(window.try_find("inbox-filter-input").is_none());

        // J / K move the selection and clamp at both ends
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 1);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "j must clamp at the last row"
        );
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            0,
            "k must clamp at the first row"
        );

        // Down / Up work like J / K
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 1);
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);

        // Tab / Shift+Tab cycle workspace splits
        let split_before = view.read(cx).inbox_state.active_split.clone();
        window.press("tab", cx);
        window.render_frame(cx);
        assert_ne!(view.read(cx).inbox_state.active_split, split_before);
        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.active_split, split_before);

        // Enter opens the selected row and returns to Chat
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .map(|s| s.id.as_str()),
            Some("kb-2"),
            "Enter must open the newest Inbox row (kb-2)"
        );

        // Alt+I again, then Esc closes the Inbox
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_stepping_disarms_outside_inbox_and_close_overlay_respects_rename_filter_hierarchy(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let (handle, view): (gpui_kit::AnyWindowHandle, Entity<MultibotView>) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![
                SessionSummary {
                    id: "c1".into(),
                    agent: AgentKind::Claude,
                    title: "One".into(),
                    source_path: "/tmp/c1.jsonl".into(),
                    updated_at_ms: 9_000,
                    ..Default::default()
                },
                SessionSummary {
                    id: "c2".into(),
                    agent: AgentKind::Codex,
                    title: "Two".into(),
                    source_path: "/tmp/c2.jsonl".into(),
                    updated_at_ms: 8_000,
                    ..Default::default()
                },
            ];
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            let k2 = v.session_key_for(&v.connection.sessions[1]);

            // Arm stepping via Inbox
            v.inbox_state.step_order = vec![k1.clone(), k2.clone()];
            v.inbox_state.step_index = Some(0);
            assert!(v.step_inbox_session(1, cx));
            assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "c2");

            // Opening a session from Sidebar (from_inbox = false) disarms stepping completely
            let s1 = v.connection.sessions[0].clone();
            v.open_session_with_tracking(s1, false, cx);
            assert!(v.inbox_state.step_index.is_none());
            assert!(v.inbox_state.step_order.is_empty());
            assert!(!v.step_inbox_session(1, cx));

            // Open Inbox with rename + matching filter active and focus Inbox
            v.main_surface = MainSurface::Inbox;
            v.inbox_state.filter_focused = true;
            v.inbox_state.filter_query = "one".into();
            v.inbox_state.rename = Some(InlineRenameState::new(k1, "c1".into(), "One".into()));
            v.focus_inbox(window, cx);
            cx.notify();
        });
        window.render_frame(cx);

        let fh = view.read_with(cx, |v, _| v.inbox_state.focus_handle.clone().unwrap());

        // 1st CloseOverlay cancels rename only
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        assert!(view.read_with(cx, |v, _| v.inbox_state.rename.is_none()
            && v.inbox_state.filter_focused
            && v.main_surface == MainSurface::Inbox));

        // 2nd CloseOverlay clears & blurs filter only
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        assert!(view.read_with(cx, |v, _| !v.inbox_state.filter_focused
            && v.inbox_state.filter_query.is_empty()
            && v.main_surface == MainSurface::Inbox));

        // 3rd CloseOverlay closes Inbox
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        assert_eq!(view.read_with(cx, |v, _| v.main_surface), MainSurface::Chat);
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_close_overlay_and_keydown_yield_to_active_modal_precedence(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let (handle, view): (gpui_kit::AnyWindowHandle, Entity<MultibotView>) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "c1".into(),
                agent: AgentKind::Claude,
                title: "Deploy Prod".into(),
                source_path: "/tmp/c1.jsonl".into(),
                updated_at_ms: 9_000,
                needs_attention: true,
                ..Default::default()
            }];
            let k1 = v.session_key_for(&v.connection.sessions[0]);
            v.main_surface = MainSurface::Inbox;
            v.inbox_state.active_split = InboxSplit::All;
            v.inbox_state.filter_focused = true;
            v.inbox_state.filter_query = "deploy".into();
            v.inbox_state.rename = Some(InlineRenameState::new(
                k1,
                "c1".into(),
                "Deploy Prod".into(),
            ));
            v.focus_inbox(window, cx);
            // Open F1 Shortcuts modal while inbox-root retains focus
            v.active_modal = ActiveModal::Shortcuts;
            cx.notify();
        });
        window.render_frame(cx);

        // Raw keydowns ('q' / 'e') while Shortcuts is open must NOT mutate or close Inbox
        view.update(cx, |v, cx| {
            let mut q_ks = gpui_kit::Keystroke::parse("q").unwrap();
            q_ks.key_char = Some("q".into());
            let ev_q = KeyDownEvent {
                keystroke: q_ks,
                is_held: false,
                prefer_character_input: false,
            };
            v.handle_inbox_keydown(&ev_q, window, cx);

            let mut e_ks = gpui_kit::Keystroke::parse("e").unwrap();
            e_ks.key_char = Some("e".into());
            let ev_e = KeyDownEvent {
                keystroke: e_ks,
                is_held: false,
                prefer_character_input: false,
            };
            v.handle_inbox_keydown(&ev_e, window, cx);

            assert_eq!(v.active_modal, ActiveModal::Shortcuts);
            assert_eq!(v.main_surface, MainSurface::Inbox);
            assert_eq!(v.inbox_state.filter_query, "deploy");
            assert!(v.inbox_state.rename.is_some());
            assert!(v.sidebar_state.workspace_store.waiting_sessions.is_empty());
        });

        let fh = view.read_with(cx, |v, _| v.inbox_state.focus_handle.clone().unwrap());

        // 1st CloseOverlay closes ActiveModal::Shortcuts FIRST, leaving Inbox + rename + filter intact
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert_eq!(v.active_modal, ActiveModal::None);
            assert_eq!(v.main_surface, MainSurface::Inbox);
            assert!(v.inbox_state.rename.is_some());
            assert_eq!(v.inbox_state.filter_query, "deploy");
            assert!(v.inbox_state.filter_focused);
        });

        // 2nd CloseOverlay walks Inbox hierarchy: cancels rename only
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert!(v.inbox_state.rename.is_none());
            assert!(v.inbox_state.filter_focused);
            assert_eq!(v.inbox_state.filter_query, "deploy");
            assert_eq!(v.main_surface, MainSurface::Inbox);
        });

        // 3rd CloseOverlay clears & blurs filter only
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        view.read_with(cx, |v, _| {
            assert!(!v.inbox_state.filter_focused);
            assert!(v.inbox_state.filter_query.is_empty());
            assert_eq!(v.main_surface, MainSurface::Inbox);
        });

        // 4th CloseOverlay propagates cleanly to multibot-root and closes Inbox -> Chat
        fh.dispatch_action(&CloseOverlay, window, cx);
        window.render_frame(cx);
        assert_eq!(view.read_with(cx, |v, _| v.main_surface), MainSurface::Chat);
    })
    .unwrap();
}

#[gpui_kit::test]
fn real_tab_and_shift_tab_in_inbox_cycle_splits_and_keep_inbox_focus(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
        crate::state::SharedAppStore::init(cx, multibot_core::MultibotSettings::default());
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let (handle, view): (gpui_kit::AnyWindowHandle, Entity<MultibotView>) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });

    let now = now_unix_ms();
    let mut empty_ws_id = String::new();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let s1 = SessionSummary {
                id: "tab-s1".into(),
                agent: AgentKind::Claude,
                title: "Tab Session 1".into(),
                updated_at_ms: now - 2_000,
                ..Default::default()
            };
            let s2 = SessionSummary {
                id: "tab-s2".into(),
                agent: AgentKind::Codex,
                title: "Tab Session 2".into(),
                updated_at_ms: now - 1_000,
                ..Default::default()
            };
            let k1 = v.session_key_for(&s1);
            v.connection.sessions = vec![s1, s2];
            // Favorites gains a session, the Backend workspace stays empty and is hidden
            v.sidebar_state.workspace_store.toggle_favorite(&k1);
            empty_ws_id = v
                .sidebar_state
                .workspace_store
                .create_workspace("Backend", Some("#3B82F6".into()))
                .expect("Backend workspace must be created")
                .id;
            cx.notify();
        });
        window.render_frame(cx);

        // Open Inbox via real Alt+I keypress (focuses inbox-root on All split)
        window.press("alt-i", cx);
        window.render_frame(cx);

        let splits = view.read_with(cx, |v, _| {
            assert_eq!(v.main_surface, MainSurface::Inbox);
            assert_eq!(v.inbox_state.active_split, InboxSplit::All);
            v.inbox_visible_splits(now_unix_ms())
        });
        assert_eq!(
            splits.iter().take(2).cloned().collect::<Vec<_>>(),
            vec![InboxSplit::All, InboxSplit::Favorites],
            "only non-empty splits stay in the bar (All + Favorites); Frequent 0 is hidden"
        );
        assert!(
            !splits.contains(&InboxSplit::Workspace(empty_ws_id.clone())),
            "the 0-session Backend workspace split must be hidden: {splits:?}"
        );
        let rendered_ws_pills = splits
            .iter()
            .filter(|split| matches!(split, InboxSplit::Workspace(_)))
            .count();
        let hidden_pill_id = format!("inbox-split-ws-{rendered_ws_pills}");
        assert!(
            window.try_find(hidden_pill_id).is_none(),
            "no pill may render for a hidden 0-session workspace split"
        );
        let start_idx = splits.iter().position(|s| *s == InboxSplit::All).unwrap();

        // Press real Tab across every visible split and wrap around back to All
        for step in 1..=splits.len() {
            window.press("tab", cx);
            window.render_frame(cx);
            let expected = &splits[(start_idx + step) % splits.len()];
            assert_eq!(
                &view.read(cx).inbox_state.active_split,
                expected,
                "Tab step {step} must advance/wrap active_split instead of being stolen by Root"
            );
            let inbox_still_focused = view
                .read(cx)
                .inbox_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window));
            assert!(
                inbox_still_focused,
                "Tab step {step} must keep focus on inbox-root"
            );
        }

        // Press real Shift+Tab to wrap backward
        window.press("shift-tab", cx);
        window.render_frame(cx);
        let expected_prev = &splits[(start_idx + splits.len() - 1) % splits.len()];
        assert_eq!(
            &view.read(cx).inbox_state.active_split,
            expected_prev,
            "Shift+Tab must wrap active_split backward"
        );

        // Return to All split via Tab and verify `j` row navigation still works because focus stayed on inbox-root
        window.press("tab", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.active_split, InboxSplit::All);
        assert_eq!(view.read(cx).inbox_state.selected_row, 0);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "`j` must still navigate Inbox rows after Tab/Shift+Tab"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_split_bar_hides_zero_count_splits_and_tab_skips_them(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
        crate::state::SharedAppStore::init(cx, multibot_core::MultibotSettings::default());
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let (handle, view): (gpui_kit::AnyWindowHandle, Entity<MultibotView>) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });

    // 1. Empty Inbox: `All` stays visible with 0 sessions, every other split is hidden
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("alt-i", cx);
        window.render_frame(cx);
        let splits = view.read_with(cx, |v, _| v.inbox_visible_splits(now_unix_ms()));
        assert_eq!(
            splits,
            vec![InboxSplit::All],
            "All must stay visible even at 0 total sessions"
        );
        assert!(
            window.try_find("inbox-tab-all").is_some(),
            "the All pill must render in an empty Inbox"
        );
        assert!(
            window.try_find("inbox-split-frequent").is_none(),
            "Frequent 0 must be hidden"
        );
        assert!(
            window.try_find("inbox-split-favorites").is_none(),
            "Favorites 0 must be hidden"
        );
    })
    .unwrap();

    // 2. Give Frequent, Favorites and Backend one session each; Empty Shelf stays at 0
    let now = now_unix_ms();
    let mut backend_ws_id = String::new();
    let mut empty_ws_id = String::new();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let s1 = SessionSummary {
                id: "hide-s1".into(),
                agent: AgentKind::Claude,
                title: "Hidden Split Session 1".into(),
                updated_at_ms: now - 3_000,
                ..Default::default()
            };
            let s2 = SessionSummary {
                id: "hide-s2".into(),
                agent: AgentKind::Codex,
                title: "Hidden Split Session 2".into(),
                updated_at_ms: now - 2_000,
                ..Default::default()
            };
            let s3 = SessionSummary {
                id: "hide-s3".into(),
                agent: AgentKind::Claude,
                title: "Hidden Split Session 3".into(),
                updated_at_ms: now - 1_000,
                ..Default::default()
            };
            let k1 = v.session_key_for(&s1);
            let k2 = v.session_key_for(&s2);
            let k3 = v.session_key_for(&s3);
            v.connection.sessions = vec![s1, s2, s3];
            let store = &mut v.sidebar_state.workspace_store;
            store.toggle_favorite(&k1);
            store.record_session_input(&k2, now);
            backend_ws_id = store
                .create_workspace("Backend", None)
                .expect("Backend workspace must be created")
                .id;
            empty_ws_id = store
                .create_workspace("Empty Shelf", None)
                .expect("Empty Shelf workspace must be created")
                .id;
            store.assign_session_workspace(&k3, &backend_ws_id);
            cx.notify();
        });
        window.render_frame(cx);

        let splits = view.read_with(cx, |v, _| v.inbox_visible_splits(now_unix_ms()));
        assert!(
            splits.contains(&InboxSplit::Frequent)
                && splits.contains(&InboxSplit::All)
                && splits.contains(&InboxSplit::Favorites)
                && splits.contains(&InboxSplit::Workspace(backend_ws_id.clone())),
            "every split with >= 1 session stays in the bar: {splits:?}"
        );
        assert!(
            !splits.contains(&InboxSplit::Workspace(empty_ws_id.clone())),
            "the 0-session Empty Shelf workspace split must be hidden: {splits:?}"
        );

        // Counts on the surviving pills still come from the live Inbox query
        for (split, expected) in [
            (InboxSplit::Frequent, 1usize),
            (InboxSplit::All, 3),
            (InboxSplit::Favorites, 1),
            (InboxSplit::Workspace(backend_ws_id.clone()), 1),
        ] {
            assert_eq!(
                view.read_with(cx, |v, _| {
                    v.compute_inbox_rows_for(&split, now_unix_ms()).len()
                }),
                expected,
                "visible split {split:?} keeps its real count"
            );
        }

        // Rendered pills: one per visible workspace split, none for the hidden one
        assert!(window.try_find("inbox-split-frequent").is_some());
        assert!(window.try_find("inbox-tab-all").is_some());
        assert!(window.try_find("inbox-split-favorites").is_some());
        let rendered_ws_pills = splits
            .iter()
            .filter(|split| matches!(split, InboxSplit::Workspace(_)))
            .count();
        assert!(
            rendered_ws_pills >= 1,
            "the non-empty workspace splits must render: {splits:?}"
        );
        assert!(
            window.try_find("inbox-split-ws-0").is_some(),
            "the first non-empty workspace pill must render"
        );
        let hidden_pill_id = format!("inbox-split-ws-{rendered_ws_pills}");
        assert!(
            window.try_find(hidden_pill_id).is_none(),
            "the 0-session Empty Shelf pill must NOT render"
        );

        // Empty workspaces stay manageable in the Sidebar/Settings workspace lists
        let managed = view.read_with(cx, |v, _| {
            v.sidebar_state
                .workspace_store
                .visible_workspaces(now_unix_ms())
                .iter()
                .map(|w| w.id.clone())
                .collect::<Vec<_>>()
        });
        assert!(
            managed.contains(&empty_ws_id),
            "empty workspaces must stay visible in the Sidebar workspace switcher"
        );
        assert!(managed.contains(&backend_ws_id));
    })
    .unwrap();

    // 3. Tab / Shift+Tab cycle strictly across the visible splits
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.inbox_state.select_all_split();
            v.focus_inbox(window, cx);
            cx.notify();
        });
        window.render_frame(cx);

        // Tab walks the visible order and wraps back to `All` after one full lap
        let order = view.read_with(cx, |v, _| v.inbox_visible_splits(now_unix_ms()));
        assert_eq!(order.first(), Some(&InboxSplit::Frequent));
        let start_idx = order
            .iter()
            .position(|split| *split == InboxSplit::All)
            .expect("All must be in the visible order");
        for step in 1..=order.len() {
            window.press("tab", cx);
            window.render_frame(cx);
            let active = view.read_with(cx, |v, _| v.inbox_state.active_split.clone());
            assert!(
                active != InboxSplit::Workspace(empty_ws_id.clone()),
                "Tab must never select a hidden 0-count split"
            );
            assert_eq!(
                active,
                order[(start_idx + step) % order.len()],
                "Tab step {step} must walk the visible splits only"
            );
        }
        assert_eq!(view.read_with(cx, |v, _| v.inbox_state.selected_row), 0);

        // Shift+Tab from All steps backward to the split before it in the visible order
        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.inbox_state.active_split.clone()),
            order[(start_idx + order.len() - 1) % order.len()],
            "Shift+Tab must wrap backward through visible splits only"
        );

        // 4. A split that empties out is dropped: Tab recovers onto a visible split
        view.update(cx, |v, cx| {
            v.inbox_state.active_split = InboxSplit::Workspace(empty_ws_id.clone());
            v.inbox_state.selected_row = 1;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("tab", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.inbox_state.active_split.clone()),
            order[(start_idx + 1) % order.len()],
            "Tab from a hidden split must land on the next visible split, never on a dead end"
        );
        assert_eq!(view.read_with(cx, |v, _| v.inbox_state.selected_row), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn compact_inbox_agent_repo_pill_reveals_on_row_hover_without_layout_shift(
    cx: &mut TestAppContext,
) {
    let (handle, view) =
        super::layout::render_inbox_rows(cx, &[("hover", "Hover session", 0)], |_| {});
    cx.update_window(handle, |_, window, cx| {
        window.hover("inbox-lifecycle-pill", cx);
        window.render_frame(cx);
        let badge = window.find("inbox-row-meta-0");
        assert!(!badge.visible());
        let preview = window.find("inbox-row-preview-0").bounds();
        let age = window.find("inbox-row-age-0").bounds();
        window.hover("inbox-row-0", cx);
        window.render_frame(cx);
        assert!(window.find("inbox-row-meta-0").visible());
        assert_eq!(window.find("inbox-row-preview-0").bounds(), preview);
        assert_eq!(window.find("inbox-row-age-0").bounds(), age);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.hover("inbox-lifecycle-pill", cx);
        window.render_frame(cx);
        assert!(!window.find("inbox-row-meta-0").visible());
        window.hover("inbox-row-0", cx);
        window.click("inbox-row-meta-0", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .unwrap()
                .id,
            "hover"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn compact_inbox_keeps_triage_keys_and_top_right_scope_interactions(cx: &mut TestAppContext) {
    let (handle, view) =
        super::layout::render_inbox_rows(cx, &[("triage", "Triage session", 0)], |_| {});
    cx.simulate_window_resize(handle, gpui_kit::size(px(720.0), px(700.0)));
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        let key = view.read(cx).compute_inbox_rows(now_unix_ms())[0]
            .session_key
            .clone();
        window.press("u", cx);
        window.render_frame(cx);
        assert!(view.read(cx).compute_inbox_rows(now_unix_ms())[0].unread);
        assert_eq!(window.find("inbox-row-0").bounds().size.height, px(38.0));
        window.press("e", cx);
        window.render_frame(cx);
        assert!(window.try_find("inbox-row-0").is_none());
        assert!(
            view.read(cx)
                .sidebar_state
                .workspace_store
                .waiting_sessions
                .contains_key(&key)
        );
        window.click("inbox-lifecycle-pill", cx);
        window.render_frame(cx);
        window.click("inbox-view-done", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.lifecycle, SessionLifecycle::Done);
        assert!(!view.read(cx).inbox_state.lifecycle_menu_open);
        assert_eq!(window.find("inbox-row-0").bounds().size.height, px(38.0));
        window.press("e", cx);
        window.render_frame(cx);
        assert!(
            !view
                .read(cx)
                .sidebar_state
                .workspace_store
                .waiting_sessions
                .contains_key(&key)
        );
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.press("e", cx);
        window.press("z", cx);
        window.render_frame(cx);
        assert!(window.find("inbox-row-0").visible());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .unwrap()
                .id,
            "triage"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn compact_inbox_dismiss_reminder_does_not_open_the_row(cx: &mut TestAppContext) {
    let (handle, view) =
        super::layout::render_inbox_rows(cx, &[("dismiss", "Due session", 0)], |v| {
            let key = v.session_key_for(&v.connection.sessions[0]);
            v.sidebar_state.workspace_store.set_reminder(
                &key,
                Some(now_unix_ms() - 1_000),
                Some("Check\nthe **build**"),
            );
        });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("dismiss-reminder-0").visible());
        assert_eq!(window.find("inbox-row-0").bounds().size.height, px(38.0));
        let preview_id = gpui_kit::ElementId::from("inbox-row-preview-0");
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Check the build" && text.path().contains(&preview_id))
        );
        window.click("dismiss-reminder-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("dismiss-reminder-0").is_none());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert!(view.read(cx).selection.selected_session.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn opening_a_chat_with_a_due_reminder_clears_its_dismiss_pill(cx: &mut TestAppContext) {
    let hour = 3_600_000;
    let (handle, view) = super::layout::render_inbox_rows(
        cx,
        &[("due", "Due chat", 0), ("later", "Later chat", 1_000)],
        |v| {
            let now = now_unix_ms();
            let due = v.session_key_for(&v.connection.sessions[0]);
            let later = v.session_key_for(&v.connection.sessions[1]);
            let store = &mut v.sidebar_state.workspace_store;
            store.set_reminder(&due, Some(now - 1_000), None);
            store.set_reminder(&later, Some(now + hour), None);
        },
    );
    cx.update_window(handle, |_, window, cx| {
        assert!(window.find("dismiss-reminder-0").visible());
        view.update(cx, |v, cx| {
            let due = v.connection.sessions[0].clone();
            let later = v.connection.sessions[1].clone();
            v.open_session_with_tracking(due, true, cx);
            v.open_session_with_tracking(later, false, cx);
            v.set_main_surface(MainSurface::Chat);
        });
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert!(window.try_find("dismiss-reminder-0").is_none());
        let v = view.read(cx);
        let due = v.session_key_for(&v.connection.sessions[0]);
        let later = v.session_key_for(&v.connection.sessions[1]);
        let store = &v.sidebar_state.workspace_store;
        let now = now_unix_ms();
        assert!(!store.reminder_due(&due, now + 2 * hour));
        // A reminder still in the future survives the open.
        assert!(!store.reminder_due(&later, now));
        assert!(store.reminder_due(&later, now + 2 * hour));
    })
    .unwrap();
}

#[gpui_kit::test]
fn alt_i_frequent_lists_latest_opened_chats_first_and_stays_frozen_while_open(
    cx: &mut TestAppContext,
) {
    let (handle, view) = super::layout::render_inbox_rows(
        cx,
        &[("a", "Chat A", 0), ("b", "Chat B", 3_000), ("c", "Bot reply", 0)],
        |v| {
            let a = v.session_key_for(&v.connection.sessions[0]);
            v.sidebar_state
                .workspace_store
                .record_session_view(&a, now_unix_ms() - 120_000);
        },
    );
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let b = v.connection.sessions[1].clone();
            v.open_session_with_tracking(b, false, cx);
            v.set_main_surface(MainSurface::Chat);
        });
        window.render_frame(cx);
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.active_split, InboxSplit::Frequent);
        // C only got a bot reply, so it stays out of Frequent.
        assert_eq!(inbox_row_ids(&view, cx), ["b", "a"]);

        // A newer open of A while the Inbox stays open does not move the rows.
        view.update(cx, |v, cx| {
            let a = v.session_key_for(&v.connection.sessions[0]);
            v.sidebar_state
                .workspace_store
                .record_session_view(&a, now_unix_ms() + 1_000);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["b", "a"]);

        // The next Alt+I ranks fresh.
        view.update(cx, |v, _| v.set_main_surface(MainSurface::Chat));
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["a", "b"]);
    })
    .unwrap();
}

fn inbox_row_ids(view: &Entity<MultibotView>, cx: &gpui_kit::App) -> Vec<String> {
    view.read(cx)
        .compute_inbox_rows(now_unix_ms())
        .into_iter()
        .map(|row| row.session_id)
        .collect()
}

fn has_text(window: &Window, text: &str) -> bool {
    gpui_kit::base::test_support::texts(window)
        .iter()
        .any(|snapshot| snapshot.text() == text)
}

#[gpui_kit::test]
fn inbox_filter_action_sorts_both_lists_immediately_and_restarts_the_cooldown(
    cx: &mut TestAppContext,
) {
    use crate::state::UiBridgeEvent;
    use multibot_proto::ServerEvent;
    use std::time::Duration;

    let (handle, view) = super::layout::render_inbox_rows(
        cx,
        &[
            ("top", "Top", 0),
            ("mid", "Mid", 1000),
            ("low", "Low", 2000),
        ],
        |v| {
            for session in &mut v.connection.sessions {
                session.last_assistant_ms = Some(session.updated_at_ms);
                session.needs_attention = true;
            }
        },
    );
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let mut session = v.connection.sessions[1].clone();
            session.last_assistant_ms = Some(now_unix_ms() + 60_000);
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                cx,
            );
        });
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["top", "mid", "low"]);
        assert!(view.read(cx).list_order.pending_list_resort);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-shift-u", cx);
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["mid", "top", "low"]);
        assert_eq!(
            view.read(cx).inbox_row_keys(),
            view.read(cx).active_ctrl_digit_order()
        );
        assert!(view.read(cx).list_order.timer.is_none());
        view.update(cx, |v, cx| {
            let mut session = v.connection.sessions[2].clone();
            session.last_assistant_ms = Some(now_unix_ms() + 120_000);
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                cx,
            );
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["mid", "top", "low"]);
        assert_eq!(
            view.read(cx).inbox_row_keys(),
            view.read(cx).active_ctrl_digit_order()
        );
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["low", "mid", "top"]);
        assert_eq!(
            view.read(cx).inbox_row_keys(),
            view.read(cx).active_ctrl_digit_order()
        );
        view.update(cx, |v, cx| {
            let mut session = v.connection.sessions[2].clone();
            session.archived = true;
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SessionUpdated { session }),
                cx,
            );
        });
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["mid", "top"]);
        assert_eq!(
            view.read(cx).inbox_row_keys(),
            view.read(cx).active_ctrl_digit_order()
        );
        assert!(window.try_find("inbox-refresh-pill").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn done_working_pill_shows_live_done_jobs_and_opens_done(cx: &mut TestAppContext) {
    let (handle, view) = super::layout::render_inbox_rows(
        cx,
        &[("busy", "Busy job", 0), ("idle", "Idle chat", 1_000)],
        |v| {
            let busy = v.connection.sessions[0].clone();
            let key = v.session_key_for(&busy);
            v.sidebar_state
                .workspace_store
                .archive_to_waiting_session(&key, now_unix_ms(), &busy);
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("inbox-done-working-pill").is_none());
        view.update(cx, |v, cx| {
            v.connection.sessions[0].working = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("inbox-done-working-pill").visible());
        assert!(has_text(window, "Done · 1 working"));
        assert!(
            window.find("inbox-done-working-pill").bounds().right()
                <= window.find("inbox-lifecycle-pill").bounds().left()
        );
        window.click("inbox-done-working-pill", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inbox_state.lifecycle, SessionLifecycle::Done);
        assert_eq!(inbox_row_ids(&view, cx), ["busy"]);
        assert!(window.try_find("inbox-done-working-pill").is_none());
    })
    .unwrap();
}

const BATCH_ROWS: &[(&str, &str, i64)] = &[
    ("a", "Alpha", 0),
    ("b", "Bravo", 1_000),
    ("c", "Charlie", 2_000),
    ("d", "Delta", 3_000),
];

fn marked_ids(view: &Entity<MultibotView>, cx: &gpui_kit::App) -> Vec<String> {
    let v = view.read(cx);
    v.compute_inbox_rows(now_unix_ms())
        .into_iter()
        .filter(|row| v.inbox_state.marked_keys.contains(&row.session_key))
        .map(|row| row.session_id)
        .collect()
}

fn lifecycle_of(view: &Entity<MultibotView>, cx: &gpui_kit::App, id: &str) -> SessionLifecycle {
    let v = view.read(cx);
    let session = v.connection.sessions.iter().find(|s| s.id == id).unwrap();
    v.sidebar_state.workspace_store.session_lifecycle(
        &v.session_key_for(session),
        session,
        now_unix_ms(),
    )
}

fn ctrl() -> Modifiers {
    Modifiers {
        control: true,
        ..Default::default()
    }
}

fn shift() -> Modifiers {
    Modifiers {
        shift: true,
        ..Default::default()
    }
}

#[gpui_kit::test]
fn x_and_shift_ranges_mark_rows_by_border_only_and_esc_clears_marks_first(
    cx: &mut TestAppContext,
) {
    let (handle, view) = super::layout::render_inbox_rows(cx, BATCH_ROWS, |_| {});
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        let row = window.find("inbox-row-0").bounds();
        let preview = window.find("inbox-row-preview-0").bounds();
        let age = window.find("inbox-row-age-0").bounds();

        window.press("x", cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["a"]);
        // Marking only recolors the 1px border: the row, its preview and its age never move.
        assert_eq!(window.find("inbox-row-0").bounds(), row);
        assert_eq!(window.find("inbox-row-preview-0").bounds(), preview);
        assert_eq!(window.find("inbox-row-age-0").bounds(), age);
        window.press("x", cx);
        assert!(marked_ids(&view, cx).is_empty());

        window.press("shift-j", cx);
        window.press("shift-down", cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["a", "b", "c"]);
        assert_eq!(view.read(cx).inbox_state.selected_row, 2);
        // Reversing direction shrinks the range back toward the anchor.
        window.press("shift-k", cx);
        window.press("shift-up", cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["a"]);
        window.press("shift-j", cx);
        window.press("j", cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["a", "b"]);
        assert_eq!(view.read(cx).inbox_state.selected_row, 2);

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(marked_ids(&view, cx).is_empty());
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_and_shift_click_mark_rows_without_opening_and_plain_click_opens(
    cx: &mut TestAppContext,
) {
    let (handle, view) = super::layout::render_inbox_rows(cx, BATCH_ROWS, |_| {});
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.click_with_modifiers("inbox-row-1", ctrl(), cx);
        window.render_frame(cx);
        window.click_with_modifiers("inbox-row-3", ctrl(), cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["b", "d"]);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        window.click_with_modifiers("inbox-row-1", ctrl(), cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["d"]);
        // Shift+Click marks the range from the last Ctrl+Click anchor (row 1).
        window.click_with_modifiers("inbox-row-3", shift(), cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["b", "c", "d"]);
        assert_eq!(view.read(cx).main_surface, MainSurface::Inbox);
        assert_eq!(view.read(cx).inbox_state.selected_row, 3);

        window.click("inbox-row-0", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(view.read(cx).inbox_state.marked_keys.is_empty());
        assert_eq!(
            view.read(cx)
                .selection
                .selected_session
                .as_ref()
                .unwrap()
                .id,
            "a"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn batch_done_marks_every_marked_row_done_and_undo_walks_back_one_by_one(
    cx: &mut TestAppContext,
) {
    let (handle, view) = super::layout::render_inbox_rows(cx, BATCH_ROWS, |_| {});
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.click_with_modifiers("inbox-row-0", ctrl(), cx);
        window.click_with_modifiers("inbox-row-2", ctrl(), cx);
        window.render_frame(cx);
        window.press("e", cx);
        window.render_frame(cx);
        assert_eq!(inbox_row_ids(&view, cx), ["b", "d"]);
        assert_eq!(lifecycle_of(&view, cx, "a"), SessionLifecycle::Done);
        assert_eq!(lifecycle_of(&view, cx, "c"), SessionLifecycle::Done);
        assert!(view.read(cx).inbox_state.marked_keys.is_empty());
        assert_eq!(view.read(cx).notice.as_deref(), Some("Marked 2 chats Done"));

        window.press("z", cx);
        window.render_frame(cx);
        assert_eq!(lifecycle_of(&view, cx, "c"), SessionLifecycle::Active);
        assert_eq!(lifecycle_of(&view, cx, "a"), SessionLifecycle::Done);

        window.press("1", cx);
        window.press("x", cx);
        window.press("shift-j", cx);
        window.press("shift-j", cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx).len(), 3);
        window.press("alt-e", cx);
        window.render_frame(cx);
        assert!(inbox_row_ids(&view, cx).is_empty());
        assert!(view.read(cx).inbox_state.marked_keys.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn batch_hibernate_applies_one_picker_choice_to_every_marked_row(cx: &mut TestAppContext) {
    let (handle, view) = super::layout::render_inbox_rows(cx, BATCH_ROWS, |_| {});
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.press("x", cx);
        window.press("shift-j", cx);
        window.render_frame(cx);
        window.press("h", cx);
        window.render_frame(cx);
        assert!(has_text(window, "Hibernate 2 chats"));
        window.click("pal-reminder-0", cx);
        window.render_frame(cx);
        assert_eq!(lifecycle_of(&view, cx, "a"), SessionLifecycle::Hibernated);
        assert_eq!(lifecycle_of(&view, cx, "b"), SessionLifecycle::Hibernated);
        assert_eq!(lifecycle_of(&view, cx, "c"), SessionLifecycle::Active);
        assert_eq!(inbox_row_ids(&view, cx), ["c", "d"]);
        assert!(view.read(cx).inbox_state.marked_keys.is_empty());

        // With nothing marked, the picker keeps its single-chat title.
        window.press("alt-h", cx);
        window.render_frame(cx);
        assert!(has_text(window, "Hibernate"));
        assert!(matches!(
            &view.read(cx).palette_state.mode,
            crate::palette::PaletteMode::Reminder {
                target: crate::palette::ReminderTarget::Sessions(keys),
                ..
            } if keys.len() == 1
        ));
    })
    .unwrap();
}

#[gpui_kit::test]
fn batch_dissolve_stops_every_marked_agent_and_clears_marks(cx: &mut TestAppContext) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (handle, view) = super::layout::render_inbox_rows(cx, BATCH_ROWS, |v| {
        v.connection.daemon_tx = Some(tx);
    });
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.click_with_modifiers("inbox-row-1", ctrl(), cx);
        window.click_with_modifiers("inbox-row-3", ctrl(), cx);
        window.render_frame(cx);
        while rx.try_recv().is_ok() {}
        window.press("ctrl-shift-w", cx);
        window.render_frame(cx);
        let mut archived = Vec::new();
        while let Ok(request) = rx.try_recv() {
            if let multibot_proto::ClientRequest::ArchiveSession {
                session_id,
                kill_process: true,
                ..
            } = request
            {
                archived.push(session_id);
            }
        }
        assert_eq!(archived, ["b", "d"]);
        assert_eq!(lifecycle_of(&view, cx, "b"), SessionLifecycle::Dissolved);
        assert_eq!(lifecycle_of(&view, cx, "d"), SessionLifecycle::Dissolved);
        assert_eq!(inbox_row_ids(&view, cx), ["a", "c"]);
        assert!(view.read(cx).inbox_state.marked_keys.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn marks_clear_when_the_split_or_view_changes(cx: &mut TestAppContext) {
    let (handle, view) = super::layout::render_inbox_rows(cx, BATCH_ROWS, |_| {});
    cx.update_window(handle, |_, window, cx| {
        window.press("alt-i", cx);
        window.render_frame(cx);
        window.press("x", cx);
        window.press("alt-shift-e", cx);
        window.render_frame(cx);
        assert!(view.read(cx).inbox_state.marked_keys.is_empty());
        window.press("alt-i", cx);
        window.press("x", cx);
        window.render_frame(cx);
        assert_eq!(marked_ids(&view, cx), ["a"]);
        window.press("q", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(view.read(cx).inbox_state.marked_keys.is_empty());
    })
    .unwrap();
}
