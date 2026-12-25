use super::*;

#[gpui_kit::test]
fn wave1_updates_offers_install_even_with_hidden_sidebar_and_dismissed_card(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.set_sidebar_mode_synced(SidebarMode::Hidden, cx);
            v.settings.dismissed_update_version = Some("9.9.9".into());
            v.update_ui
                .set_update_state(UpdateState::Available(ReleaseInfo {
                    version: "9.9.9".into(),
                    tag: "v9.9.9".into(),
                    published_at: String::new(),
                    notes: vec![],
                    asset: WindowsAssetInfo {
                        asset_name: "multibot-windows-x64.zip".into(),
                        url: "https://example.invalid/release.zip".into(),
                        sha256: "a".repeat(64),
                        size_bytes: 1024,
                        multibot_exe_sha256: "b".repeat(64),
                        multibotd_linux_x86_64_sha256: "c".repeat(64),
                        multibotd_exe_sha256: None,
                    },
                }));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_none());
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-updates", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-version-label").is_some());
        assert!(window.try_find("update-primary-btn").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn update_poller_304_triggers_zero_state_changes_and_persists_etag_and_preserves_gpu_args(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let seq = APP_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_settings = std::env::temp_dir().join(format!(
        "multibot-update-etag-{}-{seq}.json",
        std::process::id()
    ));

    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(tmp_settings.clone());
            v.handle_update_bridge_event(
                UpdateBridgeEvent::CheckCompleted {
                    outcome: CheckOutcome::UpToDate {
                        etag: Some("\"etag-1\"".into()),
                    },
                    manual: false,
                },
                cx,
            );
            assert_eq!(v.settings.last_update_etag.as_deref(), Some("\"etag-1\""));
            assert_eq!(v.update_ui.state, UpdateState::UpToDate);
            assert!(v.notice.is_none());

            // 304 Not Modified in background must NOT alter state or notice.
            v.handle_update_bridge_event(
                UpdateBridgeEvent::CheckCompleted {
                    outcome: CheckOutcome::NotModified,
                    manual: false,
                },
                cx,
            );
            assert_eq!(v.update_ui.state, UpdateState::UpToDate);
            assert!(v.notice.is_none());

            // Background rate-limit and offline check failures stay silent.
            v.handle_update_bridge_event(
                UpdateBridgeEvent::CheckCompleted {
                    outcome: CheckOutcome::RateLimited {
                        retry_after: Duration::from_secs(900),
                        etag: None,
                    },
                    manual: false,
                },
                cx,
            );
            v.handle_update_bridge_event(
                UpdateBridgeEvent::CheckFailed {
                    message: "offline".into(),
                    manual: false,
                },
                cx,
            );
            assert_eq!(v.update_ui.state, UpdateState::UpToDate);
            assert!(v.notice.is_none());

            // Manual rate-limit shows duration-free copy.
            v.handle_update_bridge_event(
                UpdateBridgeEvent::CheckCompleted {
                    outcome: CheckOutcome::RateLimited {
                        retry_after: Duration::from_secs(900),
                        etag: None,
                    },
                    manual: true,
                },
                cx,
            );
            let note = v.notice.as_deref().unwrap_or("");
            assert!(!note.is_empty());
            assert!(!contains_forbidden_duration_wording(note));

            // Available update copy & DesktopUpdaterPlatform preserves `--gpu=...` args
            let rel = ReleaseInfo {
                version: "9.9.9".into(),
                tag: "v9.9.9".into(),
                published_at: "2026-11-26T00:00:00Z".into(),
                notes: vec!["Faster chat switching".into()],
                asset: WindowsAssetInfo {
                    asset_name: "multibot-windows-x64.zip".into(),
                    url: "https://github.com/valentinyeo/multibot/releases/download/v9.9.9/multibot-windows-x64.zip".into(),
                    sha256: "a".repeat(64),
                    size_bytes: 1024,
                    multibot_exe_sha256: "b".repeat(64),
                    multibotd_linux_x86_64_sha256: "c".repeat(64),
                    multibotd_exe_sha256: None,
                },
            };
            v.handle_update_bridge_event(
                UpdateBridgeEvent::CheckCompleted {
                    outcome: CheckOutcome::UpdateAvailable {
                        release: rel,
                        etag: Some("\"etag-2\"".into()),
                    },
                    manual: true,
                },
                cx,
            );
            assert!(matches!(v.update_ui.state, UpdateState::Available(_)));
            assert!(!contains_forbidden_duration_wording(
                v.notice.as_deref().unwrap_or("")
            ));
        });
    })
    .unwrap();

    let plat = DesktopUpdaterPlatform {
        updates_dir: PathBuf::from("/tmp/updates"),
        preserved_args: vec![
            "--gpu=software".into(),
            "--update-ready".into(),
            "--version".into(),
        ],
        swapper: DefaultFileSwapper,
        launcher: DefaultProcessLauncher,
    };
    assert_eq!(
        plat.preserved_cli_args(),
        vec!["--gpu=software".to_string()]
    );
    let sanitized =
        sanitize_update_error_copy(&anyhow::anyhow!("request timed out after 30 seconds"));
    assert!(!contains_forbidden_duration_wording(&sanitized));

    let _ = std::fs::remove_file(&tmp_settings);
}

#[gpui_kit::test]
fn server_events_update_sessions_commands_search_and_interrupt(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let s1 = make_session("ev1", AgentKind::Claude, "Event Session", true);
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SessionSpawned {
                    session: s1.clone(),
                }),
                cx,
            );
            assert_eq!(v.connection.sessions.len(), 1);
            assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "ev1");

            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SessionInterrupted {
                    session_id: "ev1".into(),
                    ok: true,
                    detail: String::new(),
                }),
                cx,
            );
            assert!(!v.selection.selected_session.as_ref().unwrap().working);

            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::Commands {
                    agent: AgentKind::Claude,
                    cwd: Some("/srv/app".into()),
                    items: vec![SlashCommandItem {
                        name: "deploy".into(),
                        description: "Deploy app".into(),
                        trigger: "/".into(),
                        source: "project".into(),
                        opens_in_terminal: false,
                    }],
                }),
                cx,
            );
            assert!(
                v.slash_picker_state
                    .effective_catalog(AgentKind::Claude, TriggerMode::Slash)
                    .iter()
                    .any(|c| c.name == "deploy")
            );

            v.history.remote_search_request_id = Some("search-1".into());
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::SearchResults {
                    request_id: "search-1".into(),
                    session_id: "ev1".into(),
                    hits: vec![SearchHit {
                        message_id: "m1".into(),
                        byte_offset: 42,
                        snippet: "needle".into(),
                        role: MessageRole::Assistant,
                    }],
                    truncated: false,
                }),
                cx,
            );
            assert_eq!(v.history.remote_search_hits.len(), 1);

            v.selection.last_dispatched_prompt = Some(("local-9".into(), "retry me".into()));
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::PromptStatus {
                    session_id: "ev1".into(),
                    message_id: "local-9".into(),
                    status: "failed".into(),
                    detail: "pipe closed".into(),
                    preview: None,
                }),
                cx,
            );
            assert!(v.chat_state.failed_sends.contains_key("local-9"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn app_scoped_updater_survives_window1_close_and_etag_only_triggers_zero_sibling_redraws(
    cx: &mut TestAppContext,
) {
    let (handle1, view1) = open_test_view_with_entity(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);

    let notify_count = Arc::new(AtomicU64::new(0));
    let notify_count_c = notify_count.clone();
    let _obs = cx.update(|cx| {
        cx.observe(&view2, move |_, _| {
            notify_count_c.fetch_add(1, Ordering::SeqCst);
        })
    });

    // Background 304, UpToDate (new etag), RateLimited (new etag), and CheckFailed
    // must produce ZERO cx.notify() redraws on Window 2!
    cx.update(|cx| {
        MultibotView::apply_update_bridge_event_to_app(
            UpdateBridgeEvent::CheckCompleted {
                outcome: CheckOutcome::NotModified,
                manual: false,
            },
            cx,
        );
        MultibotView::apply_update_bridge_event_to_app(
            UpdateBridgeEvent::CheckCompleted {
                outcome: CheckOutcome::UpToDate {
                    etag: Some("\"etag-bg-1\"".into()),
                },
                manual: false,
            },
            cx,
        );
        MultibotView::apply_update_bridge_event_to_app(
            UpdateBridgeEvent::CheckCompleted {
                outcome: CheckOutcome::RateLimited {
                    retry_after: Duration::from_secs(300),
                    etag: Some("\"etag-bg-2\"".into()),
                },
                manual: false,
            },
            cx,
        );
        MultibotView::apply_update_bridge_event_to_app(
            UpdateBridgeEvent::CheckFailed {
                message: "offline".into(),
                manual: false,
            },
            cx,
        );
    });
    cx.run_until_parked();

    assert_eq!(
        notify_count.load(Ordering::SeqCst),
        0,
        "silent background 304/etag/rate-limit/error updates must trigger ZERO sibling redraws"
    );
    cx.update_window(handle2, |_, _window, cx| {
        assert_eq!(
            view2.read(cx).settings.last_update_etag.as_deref(),
            Some("\"etag-bg-2\""),
            "etag must still sync in memory without redraw"
        );
    })
    .unwrap();

    // Close Window 1 while Window 2 remains open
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

    // App-scoped updater still delivers updates to surviving Window 2!
    let rel = ReleaseInfo {
        version: "9.9.9".into(),
        tag: "v9.9.9".into(),
        published_at: "2026-11-26T00:00:00Z".into(),
        notes: vec!["Survives closing Window 1".into()],
        asset: WindowsAssetInfo {
            asset_name: "multibot-windows-x64.zip".into(),
            url: "https://github.com/valentinyeo/multibot/releases/download/v9.9.9/multibot-windows-x64.zip".into(),
            sha256: "a".repeat(64),
            size_bytes: 2048,
            multibot_exe_sha256: "b".repeat(64),
            multibotd_linux_x86_64_sha256: "c".repeat(64),
            multibotd_exe_sha256: None,
        },
    };
    cx.update(|cx| {
        MultibotView::apply_update_bridge_event_to_app(
            UpdateBridgeEvent::CheckCompleted {
                outcome: CheckOutcome::UpdateAvailable {
                    release: rel,
                    etag: Some("\"etag-bg-3\"".into()),
                },
                manual: true,
            },
            cx,
        );
    });
    cx.run_until_parked();

    cx.update_window(handle2, |_, _window, cx| {
        let v2 = view2.read(cx);
        assert!(matches!(v2.update_ui.state, UpdateState::Available(_)));
        assert_eq!(v2.notice.as_deref(), Some("Multibot v9.9.9 is ready."));
    })
    .unwrap();
    assert!(notify_count.load(Ordering::SeqCst) > 0);
    drop(_obs);
    let _ = (handle2, view2);
}

#[gpui_kit::test]
fn inbox_prev_clamp_rename_guards_find_focus_and_update_error_sanitizer(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let s1 = make_session("p1", AgentKind::Claude, "One", false);
        let s2 = make_session("p2", AgentKind::Claude, "Two", false);
        let s3 = make_session("p3", AgentKind::Claude, "Three", false);

        // 1. InboxPrev (Alt+K) clamps out-of-range selected_row before decrementing
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone(), s3.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.main_surface = MainSurface::Inbox;
            v.inbox_state.select_all_split();
            v.inbox_state.selected_row = 99;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("alt-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.selected_row,
            1,
            "Alt+K must clamp selected_row=99 to count-1 (2) before decrementing to 1"
        );

        // 2. F2, Alt+J, Alt+K must NOT clobber draft or move selection while inline rename is active
        let k1 = view.read(cx).session_key_for(&s1);
        view.update(cx, |v, cx| {
            v.inbox_state.rename = Some(InlineRenameState::new(
                k1,
                "p1".into(),
                "In-progress draft".into(),
            ));
            cx.notify();
        });
        window.render_frame(cx);
        window.press("f2", cx);
        window.press("alt-j", cx);
        window.press("alt-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inbox_state.rename.as_ref().unwrap().draft,
            "In-progress draft"
        );
        assert_eq!(view.read(cx).inbox_state.selected_row, 1);

        // 3. Ctrl+F while prompt_input is focused moves focus away from composer so typing
        //    goes straight to Find bar without leaking into composer Input
        view.update(cx, |v, cx| {
            v.inbox_state.rename = None;
            v.main_surface = MainSurface::Chat;
            v.history.messages = vec![ChatMessage {
                id: "m1".into(),
                role: MessageRole::Assistant,
                text: "Find this needle here".into(),
                ..Default::default()
            }];
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("keep draft", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-f", cx);
        for k in ["n", "e", "e", "d", "l", "e"] {
            window.press(k, cx);
        }
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        assert_eq!(view.read(cx).chat_state.find_query, "needle");
        assert_eq!(view.read(cx).chat_state.find_matches, vec![0]);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "keep draft",
            "Ctrl+F typing must never leak into composer prompt_input"
        );
    })
    .unwrap();

    // 4. sanitize_update_error_copy catches millisecond/timeout patterns AND post-truncation words
    let ms_err = sanitize_update_error_copy(&anyhow::anyhow!(
        "new binary did not signal readiness within 15000ms"
    ));
    assert_eq!(ms_err, GENERIC_UPDATE_ERROR_COPY);
    assert!(!ms_err.contains("15000ms"));
    assert!(!contains_forbidden_duration_wording(&ms_err));

    // 173 'a's + " secondaries" -> first 180 chars end in " second" (forbidden after truncation!)
    let tricky = format!("{} secondaries failed", "a".repeat(173));
    assert!(!contains_forbidden_duration_wording(&tricky));
    let post_trunc = sanitize_update_error_copy(&anyhow::anyhow!("{tricky}"));
    assert_eq!(post_trunc, GENERIC_UPDATE_ERROR_COPY);
    assert!(!contains_forbidden_duration_wording(&post_trunc));

    // Plain non-duration error passes through untouched
    let plain = sanitize_update_error_copy(&anyhow::anyhow!("checksum mismatch on multibot.exe"));
    assert_eq!(plain, "checksum mismatch on multibot.exe");
}

#[gpui_kit::test]
fn collapsed_sidebar_background_update_available_syncs_silently_for_palette_and_expand(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);

    // Collapse the sidebar (Open -> Collapsed)
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        assert_eq!(view.read(cx).settings.sidebar_mode, SidebarMode::Collapsed);
    })
    .unwrap();
    cx.run_until_parked();

    // Observe cx.notify() redraws AFTER collapsing
    let notify_count = Arc::new(AtomicU64::new(0));
    let notify_count_c = notify_count.clone();
    let _obs = cx.update(|cx| {
        cx.observe(&view, move |_, _| {
            notify_count_c.fetch_add(1, Ordering::SeqCst);
        })
    });

    let rel = ReleaseInfo {
        version: "0.2.0".into(),
        tag: "v0.2.0".into(),
        published_at: "2026-11-26T00:00:00Z".into(),
        notes: vec!["Background release note".into()],
        asset: WindowsAssetInfo {
            asset_name: "multibot-windows-x64.zip".into(),
            url: "https://github.com/valentinyeo/multibot/releases/download/v0.2.0/multibot-windows-x64.zip".into(),
            sha256: "a".repeat(64),
            size_bytes: 2048,
            multibot_exe_sha256: "b".repeat(64),
            multibotd_linux_x86_64_sha256: "c".repeat(64),
            multibotd_exe_sha256: None,
        },
    };

    // Background poller discovers v0.2.0 while sidebar is Collapsed
    cx.update(|cx| {
        MultibotView::apply_update_bridge_event_to_app(
            UpdateBridgeEvent::CheckCompleted {
                outcome: CheckOutcome::UpdateAvailable {
                    release: rel.clone(),
                    etag: Some("\"etag-v020\"".into()),
                },
                manual: false,
            },
            cx,
        );
    });
    cx.run_until_parked();

    // 1. ZERO cx.notify() redraws while sidebar is Collapsed!
    assert_eq!(
        notify_count.load(Ordering::SeqCst),
        0,
        "background UpdateAvailable while sidebar is Collapsed must trigger ZERO redraws"
    );

    // 2. State IS synced in memory so Ctrl+K Palette immediately shows Download & Relaunch + Changelog!
    cx.update_window(handle, |_, window, cx| {
        {
            let v = view.read(cx);
            assert_eq!(v.update_ui.state, UpdateState::Available(rel.clone()));
            assert_eq!(
                v.update_ui
                    .last_release
                    .as_ref()
                    .map(|r| r.version.as_str()),
                Some("0.2.0")
            );
            let entries = v.update_ui.palette_entries(multibot_proto::build_version());
            assert!(
                entries
                    .iter()
                    .any(|e| e.label == "Update: Download & Relaunch"),
                "Ctrl+K must immediately offer 'Update: Download & Relaunch', got: {entries:?}"
            );
            assert!(!v.update_ui.is_card_visible(
                v.settings.sidebar_mode,
                v.sidebar_state.is_shown(),
                v.settings.dismissed_update_version.as_deref(),
            ));
        }

        // Open Ctrl+K and verify Changelog opens independently of update notes
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        view.update(cx, |v, cx| {
            assert!(v.execute_update_palette_command(
                crate::update_ui::PALETTE_CMD_UPDATE_CHANGELOG,
                cx
            ));
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Changelog);
        assert!(window.find("changelog-modal").visible());
        window.press("escape", cx);
        window.render_frame(cx);

        // 3. Expand sidebar back to Open (Collapsed -> Hidden -> Open via Ctrl+Shift+B x2)
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Hidden);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);

        let v = view.read(cx);
        assert_eq!(v.sidebar_state.mode, SidebarMode::Open);
        assert_eq!(v.update_ui.state, UpdateState::Available(rel));
        assert!(
            v.update_ui.is_card_visible(
                v.settings.sidebar_mode,
                v.sidebar_state.is_shown(),
                v.settings.dismissed_update_version.as_deref(),
            ),
            "Update Card must immediately become visible when expanding sidebar to Open"
        );
    })
    .unwrap();

    drop(_obs);
    let _ = (handle, view);
}

#[gpui_kit::test]
fn unmounted_button_focus_recovers_for_shortcuts_sidebar_settings_find_and_update_card(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let s1 = make_session("btn-s1", AgentKind::Claude, "Alpha", false);
    let s2 = make_session("btn-s2", AgentKind::Codex, "Beta", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone(), s2.clone()];
            v.select_session(s1.clone(), cx);
            v.history.messages = vec![ChatMessage {
                id: "m1".into(),
                role: MessageRole::Assistant,
                text: "alpha needle beta".into(),
                ..Default::default()
            }];
            window.focus(&v.focus.root_focus_handle, cx);
            cx.notify();
        });
        window.render_frame(cx);

        // 1a. F1 -> Shift+Tab (focuses close-shortcuts Button) -> F1 (toggle-close) -> Ctrl+K
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert!(
            !view.read_with(cx, |v, cx| v.is_focused_on_mounted_known_handle(window, cx)),
            "Shift+Tab in F1 Shortcuts must keep focus on opaque close-shortcuts Button on steady-state render"
        );
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after closing F1 Shortcuts while close-shortcuts Button was focused"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // 1b. F1 -> Shift+Tab (focuses close-shortcuts Button) -> Enter (activates button) -> Ctrl+K
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        window.press("shift-tab", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::None,
            "Enter on focused close-shortcuts Button must close Shortcuts modal"
        );
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after activating close-shortcuts Button via Enter"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // 2. SidebarMode::Open -> Tab, Tab (focuses sidebar Button) -> Ctrl+Shift+B -> Ctrl+K & reopen
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Open);
        window.press("tab", cx);
        window.press("tab", cx);
        window.render_frame(cx);
        assert!(
            !view.read_with(cx, |v, cx| v.is_focused_on_mounted_known_handle(window, cx)),
            "Tab, Tab in Open sidebar must focus a sidebar Button"
        );
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Collapsed);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after collapsing sidebar while sidebar Button was focused"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).sidebar_state.mode, SidebarMode::Hidden);
        window.press("ctrl-shift-b", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).sidebar_state.mode,
            SidebarMode::Open,
            "Ctrl+Shift+B must reopen sidebar after button-focus recovery"
        );

        // 3. Ctrl+, (Settings) -> Tab onto Settings Button -> Ctrl+1 (JumpSession1 -> Chat) -> Ctrl+K
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Settings);
        window.press("shift-tab", cx);
        window.render_frame(cx);
        assert!(
            !view.read_with(cx, |v, cx| v.is_focused_on_mounted_known_handle(window, cx)),
            "Shift+Tab in Settings must focus a Settings Button"
        );
        window.press("ctrl-1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after Ctrl+1 switches Settings -> Chat while Settings Button was focused"
        );
        window.press("escape", cx);
        window.render_frame(cx);

        // 4. Ctrl+F (Find bar) -> Tab onto chat-find-close -> Enter -> Ctrl+K
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        // Two header icon buttons precede the three Find controls.
        view.update(cx, |v, cx| {
            if let Some(fh) = v.chat_state.focus_handle.clone() {
                window.focus(&fh, cx);
            }
        });
        window.render_frame(cx);
        for _ in 0..5 {
            window.press("tab", cx);
            window.render_frame(cx);
        }
        assert!(
            !view.read_with(cx, |v, cx| v.is_focused_on_mounted_known_handle(window, cx)),
            "Tab from chat-panel must focus chat-find-close Button"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).chat_state.find_open,
            "Enter on focused chat-find-close Button must close the Find bar"
        );
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after closing Find bar via focused chat-find-close Button"
        );
        window.press("escape", cx);
        window.render_frame(cx);

        // 5a. Update Card visible -> Tab onto update-later-btn -> Enter -> Ctrl+K
        let rel = ReleaseInfo {
            version: "9.8.7".into(),
            tag: "v9.8.7".into(),
            published_at: "2026-11-26T00:00:00Z".into(),
            notes: vec!["Faster switching".into()],
            asset: WindowsAssetInfo {
                asset_name: "multibot-windows-x64.zip".into(),
                url: "https://github.com/valentinyeo/multibot/releases/download/v9.8.7/multibot-windows-x64.zip".into(),
                sha256: "a".repeat(64),
                size_bytes: 1024,
                multibot_exe_sha256: "b".repeat(64),
                multibotd_linux_x86_64_sha256: "c".repeat(64),
                multibotd_exe_sha256: None,
            },
        };
        view.update(cx, |v, cx| {
            v.update_ui.set_update_state(UpdateState::Available(rel.clone()));
            v.focus_sidebar(window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(view.read(cx).update_ui.is_card_visible(
            view.read(cx).settings.sidebar_mode,
            view.read(cx).sidebar_state.is_shown(),
            view.read(cx).settings.dismissed_update_version.as_deref(),
        ));
        // Reach the action through keyboard navigation, independent of chrome count.
        for _ in 0..12 {
            if window.find("update-later-btn").focused() == Some(true) { break; }
            window.press("tab", cx);
            window.render_frame(cx);
        }
        assert_eq!(window.find("update-later-btn").focused(), Some(true));
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).update_ui.is_card_visible(
                view.read(cx).settings.sidebar_mode,
                view.read(cx).sidebar_state.is_shown(),
                view.read(cx).settings.dismissed_update_version.as_deref(),
            ),
            "Enter on focused update-later-btn must dismiss the Update Card"
        );
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must work after dismissing Update Card via focused update-later-btn"
        );
        window.press("escape", cx);
        window.render_frame(cx);

        // 5b. Structural FocusLayoutSignature recovery when Update Card unmounts without click handler
        let mut rel2 = rel;
        rel2.version = "9.9.9".into();
        rel2.tag = "v9.9.9".into();
        view.update(cx, |v, cx| {
            v.update_ui.set_update_state(UpdateState::Available(rel2));
            v.focus_sidebar(window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        for _ in 0..12 {
            if window.find("update-later-btn").focused() == Some(true) { break; }
            window.press("tab", cx);
            window.render_frame(cx);
        }
        assert_eq!(window.find("update-later-btn").focused(), Some(true));
        // Background state change unmounts update card without any button click handler running
        view.update(cx, |v, cx| {
            v.update_ui.set_update_state(UpdateState::UpToDate);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).active_modal,
            ActiveModal::Palette,
            "Ctrl+K must recover via FocusLayoutSignature even when Update Card unmounts externally"
        );
    })
    .unwrap();
}
