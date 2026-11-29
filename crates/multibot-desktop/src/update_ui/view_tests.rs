use super::*;

// ---------------------------------------------------------------------

#[gpui_kit::test]
fn headless_update_card_renders_toggles_notes_and_respects_sidebar_mode(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    let guard = TempSettingsGuard::new("card-notes");

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(guard.settings_path.clone());
            v.settings.sidebar_mode = SidebarMode::Open;
            v.settings.dismissed_update_version = None;
            v.set_update_state(
                UpdateState::Available(sample_release(
                    "0.1.5",
                    vec!["Note 1", "Note 2", "Note 3", "Note 4", "Note 5"],
                )),
                cx,
            );
        });
        window.render_frame(cx);

        assert!(window.try_find("update-card").is_some());
        assert!(window.try_find("update-primary-btn").is_some());
        assert!(window.try_find("update-later-btn").is_some());
        assert!(window.try_find("update-dismiss-x").is_some());
        assert!(window.try_find("update-notes-toggle-btn").is_some());

        // Expand notes via live click.
        window.click("update-notes-toggle-btn", cx);
        window.render_frame(cx);
        assert!(view.read(cx).update_ui.notes_expanded);

        // Collapse notes via live click.
        window.click("update-notes-toggle-btn", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).update_ui.notes_expanded);

        // Collapsed sidebar hides card.
        view.update(cx, |v, cx| {
            v.settings.sidebar_mode = SidebarMode::Collapsed;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn headless_later_dismiss_persists_to_disk_until_strictly_newer_semver(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    let guard = TempSettingsGuard::new("later-dismiss");

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(guard.settings_path.clone());
            v.settings.sidebar_mode = SidebarMode::Open;
            v.settings.dismissed_update_version = None;
            v.set_update_state(
                UpdateState::Available(sample_release("0.1.5", vec!["Smooth updates"])),
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_some());

        // Click "Later" -> hides card and persists dismissed_update_version = "0.1.5".
        window.click("update-later-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_none());

        let reloaded = MultibotSettings::load_from(&guard.settings_path).unwrap();
        assert_eq!(reloaded.dismissed_update_version.as_deref(), Some("0.1.5"));

        // Older version stays hidden.
        view.update(cx, |v, cx| {
            v.set_update_state(
                UpdateState::Available(sample_release("0.1.4", vec!["Old"])),
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_none());

        // Strictly newer SemVer reappears!
        view.update(cx, |v, cx| {
            v.set_update_state(
                UpdateState::Available(sample_release("0.1.6", vec!["Brand new"])),
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_some());

        // Clicking the close button also dismisses and persists "0.1.6".
        window.click("update-dismiss-x", cx);
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_none());
        let reloaded2 = MultibotSettings::load_from(&guard.settings_path).unwrap();
        assert_eq!(reloaded2.dismissed_update_version.as_deref(), Some("0.1.6"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn update_pill_works_in_chat_and_inbox_without_open_sidebar(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    cx.update_window(handle, |_, window, cx| {
        for surface in [
            crate::state::MainSurface::Chat,
            crate::state::MainSurface::Inbox,
        ] {
            let release = sample_release("0.2.0", vec![]);
            view.update(cx, |v, cx| {
                v.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
                v.set_main_surface(surface);
                v.set_update_state(UpdateState::Available(release.clone()), cx);
            });
            window.render_frame(cx);
            assert!(window.try_find("update-card").is_none());
            assert!(window.try_find("update-header-btn").is_some());
            window.click("update-header-btn", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).update_ui.pending_action,
                Some(UpdateUiAction::DownloadAndRestart(release))
            );
            assert_eq!(window.find("update-header-btn").disabled(), Some(true));
            view.update(cx, |v, cx| {
                v.set_update_state(
                    UpdateState::Applying {
                        version: "0.2.0".into(),
                    },
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(window.find("update-header-btn").disabled(), Some(true));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn headless_primary_cta_progress_verifying_ready_and_error_retry(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    let guard = TempSettingsGuard::new("cta-lifecycle");

    cx.update_window(handle, |_, window, cx| {
        let rel = sample_release("0.2.0", vec!["Auto-updater ready"]);
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(guard.settings_path.clone());
            v.settings.sidebar_mode = SidebarMode::Open;
            v.settings.dismissed_update_version = None;
            v.set_update_state(UpdateState::Available(rel.clone()), cx);
        });
        window.render_frame(cx);

        // One click starts the download and automatic restart.
        window.click("update-primary-btn", cx);
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).update_ui.state,
            UpdateState::Downloading { .. }
        ));
        assert_eq!(
            view.read(cx).update_ui.pending_action,
            Some(UpdateUiAction::DownloadAndRestart(rel))
        );
        assert!(window.try_find("update-progress-track").is_some());

        // Verifying state renders card cleanly.
        view.update(cx, |v, cx| {
            v.set_update_state(
                UpdateState::Verifying {
                    version: "0.2.0".into(),
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_some());

        // Installation stays visible until the updated app takes over.
        let staged = sample_staged("0.2.0", vec!["Ready"]);
        view.update(cx, |v, cx| {
            v.set_update_state(UpdateState::ReadyToRestart(staged.clone()), cx);
        });
        window.render_frame(cx);
        window.click("update-primary-btn", cx);
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).update_ui.state,
            UpdateState::Applying { .. }
        ));
        assert_eq!(
            view.read(cx).update_ui.pending_action,
            Some(UpdateUiAction::ApplyAndRestart(staged))
        );
        assert!(window.try_find("update-card").is_some());
        assert!(window.try_find("update-primary-btn").is_none());

        // Retryable error shows Retry button and clicking it retries download.
        view.update(cx, |v, cx| {
            v.set_update_state(
                UpdateState::Error {
                    message: "Connection interrupted.".into(),
                    retryable: true,
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("update-retry-btn").is_some());
        window.click("update-retry-btn", cx);
        window.render_frame(cx);
        assert!(matches!(
            view.read(cx).update_ui.state,
            UpdateState::Downloading { .. }
        ));

        // Non-retryable error omits Retry button, Dismiss button hides card.
        view.update(cx, |v, cx| {
            v.set_update_state(
                UpdateState::Error {
                    message: "Install directory is read-only.".into(),
                    retryable: false,
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("update-retry-btn").is_none());
        assert!(window.try_find("update-error-dismiss-btn").is_some());
        window.click("update-error-dismiss-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn headless_palette_update_commands_execute_directly(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    let guard = TempSettingsGuard::new("palette-cmds");

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(guard.settings_path.clone());
            v.set_update_state(
                UpdateState::Available(sample_release("0.3.0", vec!["Instant dark card"])),
                cx,
            );

            // Verify all 4 Ctrl+K commands are present and free of duration wording.
            let cmds = v.update_palette_commands();
            assert_eq!(cmds.len(), 4);
            let ids: Vec<&str> = cmds.iter().map(|c| c.id.as_str()).collect();
            assert_eq!(
                ids,
                vec![
                    PALETTE_CMD_UPDATE_CHECK,
                    PALETTE_CMD_UPDATE_ACTION,
                    PALETTE_CMD_UPDATE_RESTART,
                    PALETTE_CMD_UPDATE_CHANGELOG,
                ]
            );
            for c in &cmds {
                assert!(!contains_forbidden_duration_wording(&c.label));
            }

            // 1. Changelog opens the offline release history, not an update notice.
            assert!(v.execute_update_palette_command(PALETTE_CMD_UPDATE_CHANGELOG, cx));
            assert_eq!(v.active_modal, crate::state::ActiveModal::Changelog);

            // 2. Check command triggers CheckForUpdates.
            assert!(v.execute_update_palette_command(PALETTE_CMD_UPDATE_CHECK, cx));
            assert_eq!(v.update_ui.state, UpdateState::Checking);
            assert_eq!(
                v.update_ui.pending_action,
                Some(UpdateUiAction::CheckForUpdates)
            );

            // 3. Restart command triggers RestartApp once the check has finished.
            v.set_update_state(UpdateState::UpToDate, cx);
            assert!(v.execute_update_palette_command(PALETTE_CMD_UPDATE_RESTART, cx));
            assert_eq!(v.update_ui.pending_action, Some(UpdateUiAction::RestartApp));
            assert_eq!(v.notice.as_deref(), Some("Restarting Multi Bot..."));

            // 4. Unknown command returns false.
            assert!(!v.execute_update_palette_command("pal-cmd-unknown", cx));
        });
        window.render_frame(cx);
    })
    .unwrap();
}

#[test]
fn defense_in_depth_strips_forbidden_duration_notes_from_card() {
    let injected = sample_release(
        "0.4.0",
        vec![
            "Update takes 5 seconds",
            "Reloads in ~3s",
            "Downloads in ~2m",
            "Startup in 5min or 30s",
            "Ready in a\x0bfew moments",
            // NBSP duration bypasses
            "Installs in a\u{00A0}few clicks",
            "Done in 5\u{00A0}s",
            // Bidi overrides & isolates
            "Bidi RLO \u{202E} exe.tobitlum",
            "Bidi LRE \u{202A} spoofed",
            "Bidi LRI \u{2066} spoofed \u{2069}",
            "Bidi RLI \u{2067} spoofed \u{2069}",
            "Bidi FSI \u{2068} spoofed \u{2069}",
            // Bidi-split duration bypasses
            "Installs in a\u{202E}few clicks",
            "Done in 5\u{202E}s",
            // C1 controls (embedded and leading, checked before trim)
            "C1 next-line \u{0085} spoofed",
            "\u{0085}Leading C1",
            // ANSI ESC
            "ANSI \x1b[31mred text",
            // Unicode line & paragraph separators (embedded and leading)
            "Line sep \u{2028} injected",
            "Para sep \u{2029} injected",
            "\u{2028}Leading line sep",
            "\u{2029}Leading para sep",
            // Embedded & leading newlines
            "Multi\nline injection",
            "\nLeading newline",
            // ZWSP / BOM duration bypasses
            "Installs in a\u{200B}few clicks",
            "Done in 5\u{200B}s",
            "Ready in a\u{FEFF}few clicks",
            "Done in 5\u{FEFF}s",
            // Clean plain-English notes (including compound ZWJ emoji) that MUST survive
            "Clean dark sidebar",
            "Team sync 👩‍💻 & family workspaces 👨‍👩‍👧",
        ],
    );
    let mut ui = UpdateUiState::default();
    ui.set_update_state(UpdateState::Available(injected));

    let card_lines = ui.formatted_card_strings();
    assert!(card_lines.iter().any(|s| s == "• Clean dark sidebar"));
    assert!(
        card_lines
            .iter()
            .any(|s| s == "• Team sync 👩‍💻 & family workspaces 👨‍👩‍👧")
    );
    for s in &card_lines {
        assert!(
            !contains_forbidden_duration_wording(s),
            "forbidden duration wording leaked into card: {s:?}"
        );
        assert!(
            !has_forbidden_control_or_bidi(s),
            "forbidden control/bidi char leaked into card: {s:?}"
        );
    }
    assert!(!card_lines.iter().any(|s| s == "Show more"));

    // If every injected note is forbidden, no bullets render.
    let all_bad = sample_staged(
        "0.4.0",
        vec![
            "Update takes 5 seconds",
            "ETA: 2 minutes",
            "\u{0085}Leading C1",
            "Bidi RLO \u{202E} spoofed",
            "Done in 5\u{200B}s",
            "Ready in a\u{FEFF}few clicks",
        ],
    );
    ui.set_update_state(UpdateState::ReadyToRestart(all_bad));
    assert!(
        ui.visible_notes(&["Update takes 5 seconds".into()])
            .is_empty()
    );
    assert!(
        UpdateUiState::safe_notes(&[
            "\u{0085}Leading C1".into(),
            "Installs in a\u{202E}few clicks".into(),
            "Done in 5\u{200B}s".into(),
            "Done in 5\u{FEFF}s".into(),
        ])
        .is_empty()
    );
    for s in ui.formatted_card_strings() {
        assert!(!contains_forbidden_duration_wording(&s));
        assert!(!has_forbidden_control_or_bidi(&s));
    }
}

#[gpui_kit::test]
fn headless_primary_action_clears_v_prefixed_and_padded_dismissed_version(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    let guard = TempSettingsGuard::new("dismiss-clear-v");

    for dismissed_raw in ["v0.1.5", " 0.1.5 ", "v0.1.6"] {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.update_ui.settings_path_override = Some(guard.settings_path.clone());
                v.settings.sidebar_mode = SidebarMode::Open;
                v.settings.dismissed_update_version = Some(dismissed_raw.to_string());
                v.persist_update_settings(cx);
                v.set_update_state(
                    UpdateState::Available(sample_release("0.1.5", vec!["Faster search"])),
                    cx,
                );
            });
            window.render_frame(cx);
            // Card starts hidden while version is dismissed.
            assert!(
                window.try_find("update-card").is_none(),
                "expected card hidden for dismissed={dismissed_raw:?}"
            );

            // User explicitly triggers update via Ctrl+K primary action -> clears dismissal!
            view.update(cx, |v, cx| {
                v.trigger_primary_update_action(cx);
            });
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).settings.dismissed_update_version,
                None,
                "expected dismissed_update_version cleared for {dismissed_raw:?}"
            );
            let reloaded = MultibotSettings::load_from(&guard.settings_path).unwrap();
            assert_eq!(reloaded.dismissed_update_version, None);

            // Once download finishes -> ReadyToRestart("0.1.5") card MUST be visible!
            view.update(cx, |v, cx| {
                v.set_update_state(
                    UpdateState::ReadyToRestart(sample_staged("0.1.5", vec!["Faster search"])),
                    cx,
                );
            });
            window.render_frame(cx);
            assert!(
                window.try_find("update-card").is_some(),
                "expected ReadyToRestart card visible after clearing {dismissed_raw:?}"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn headless_trigger_update_check_ignores_in_flight_states(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);

    cx.update_window(handle, |_, window, cx| {
        // Downloading + update_in_flight = true -> trigger_update_check must be a no-op
        view.update(cx, |v, cx| {
            v.settings.sidebar_mode = SidebarMode::Open;
            v.updater.update_in_flight = true;
            v.update_ui.pending_action = None;
            v.set_update_state(
                UpdateState::Downloading {
                    version: "0.2.0".into(),
                    bytes_done: 512,
                    bytes_total: Some(1024),
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("update-card").is_some());

        view.update(cx, |v, cx| {
            v.trigger_update_check(cx);
        });
        window.render_frame(cx);
        assert!(
            matches!(
                view.read(cx).update_ui.state,
                UpdateState::Downloading {
                    bytes_done: 512,
                    ..
                }
            ),
            "trigger_update_check must NOT overwrite Downloading state"
        );
        assert_eq!(
            view.read(cx).update_ui.pending_action,
            None,
            "trigger_update_check must NOT queue a duplicate CheckForUpdates while Downloading"
        );
        assert!(
            window.try_find("update-card").is_some(),
            "#update-card must stay visible while Downloading"
        );

        // Verifying, Applying, and Checking states (even with update_in_flight = false) must also be guarded
        for active_state in [
            UpdateState::Checking,
            UpdateState::Verifying {
                version: "0.2.0".into(),
            },
            UpdateState::Applying {
                version: "0.2.0".into(),
            },
        ] {
            view.update(cx, |v, cx| {
                v.updater.update_in_flight = false;
                v.update_ui.pending_action = None;
                v.update_ui.state = active_state.clone();
                v.trigger_update_check(cx);
            });
            assert_eq!(
                view.read(cx).update_ui.state,
                active_state,
                "trigger_update_check must NOT overwrite {active_state:?}"
            );
            assert_eq!(view.read(cx).update_ui.pending_action, None);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn update_background_results_preserve_active_and_staged_phases(cx: &mut TestAppContext) {
    use crate::state::UpdateBridgeEvent;
    use multibot_updater::CheckOutcome;

    let (handle, _view) = open_test_view(cx);
    cx.update_window(handle, |_, _, cx| {
        for state in [
            UpdateState::Checking,
            UpdateState::Downloading {
                version: "0.2.0".into(),
                bytes_done: 42,
                bytes_total: Some(100),
            },
            UpdateState::Verifying {
                version: "0.2.0".into(),
            },
            UpdateState::Applying {
                version: "0.2.0".into(),
            },
            UpdateState::ReadyToRestart(sample_staged("0.2.0", vec![])),
            UpdateState::Available(sample_release("0.2.0", vec![])),
        ] {
            for in_flight in [false, true] {
                if matches!(state, UpdateState::Available(_)) && !in_flight {
                    continue;
                }
                let release = sample_release("0.2.0", vec![]);
                {
                    let store = cx.global_mut::<SharedAppStore>();
                    store.update_state = state.clone();
                    store.update_last_release = Some(release.clone());
                    store.update_in_flight = in_flight;
                }
                let revision = cx.global::<SharedAppStore>().revision;
                for event in [
                    UpdateBridgeEvent::CheckCompleted {
                        outcome: CheckOutcome::UpdateAvailable {
                            release: sample_release("0.3.0", vec![]),
                            etag: Some("new-release".into()),
                        },
                        manual: false,
                    },
                    UpdateBridgeEvent::CheckCompleted {
                        outcome: CheckOutcome::UpToDate {
                            etag: Some("up-to-date".into()),
                        },
                        manual: false,
                    },
                    UpdateBridgeEvent::CheckCompleted {
                        outcome: CheckOutcome::NotModified,
                        manual: false,
                    },
                    UpdateBridgeEvent::CheckCompleted {
                        outcome: CheckOutcome::RateLimited {
                            retry_after: std::time::Duration::from_secs(900),
                            etag: Some("limited".into()),
                        },
                        manual: false,
                    },
                    UpdateBridgeEvent::CheckFailed {
                        message: "offline".into(),
                        manual: false,
                    },
                ] {
                    MultibotView::apply_update_bridge_event_to_app(event, cx);
                    let store = cx.global::<SharedAppStore>();
                    assert_eq!(store.update_state, state);
                    assert_eq!(store.update_in_flight, in_flight);
                    assert_eq!(store.update_last_release, Some(release.clone()));
                    assert_eq!(store.revision, revision);
                }
                assert_eq!(
                    cx.global::<SharedAppStore>()
                        .settings
                        .last_update_etag
                        .as_deref(),
                    Some("limited")
                );
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn update_busy_actions_do_not_dispatch_duplicates(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            v.updater.update_action_tx = Some(tx);
            for state in [
                UpdateState::Available(sample_release("0.2.0", vec![])),
                UpdateState::ReadyToRestart(sample_staged("0.2.0", vec![])),
                UpdateState::Error {
                    message: "offline".into(),
                    retryable: true,
                },
                UpdateState::Idle,
                UpdateState::Checking,
                UpdateState::Downloading {
                    version: "0.2.0".into(),
                    bytes_done: 0,
                    bytes_total: None,
                },
                UpdateState::Verifying {
                    version: "0.2.0".into(),
                },
                UpdateState::Applying {
                    version: "0.2.0".into(),
                },
            ] {
                for (in_flight, shared_in_flight) in [(false, false), (true, false), (false, true)]
                {
                    if !in_flight
                        && !shared_in_flight
                        && !matches!(
                            state,
                            UpdateState::Checking
                                | UpdateState::Downloading { .. }
                                | UpdateState::Verifying { .. }
                                | UpdateState::Applying { .. }
                        )
                    {
                        continue;
                    }
                    v.update_ui.state = state.clone();
                    v.updater.update_in_flight = in_flight;
                    cx.global_mut::<SharedAppStore>().update_in_flight = shared_in_flight;
                    v.retry_update(cx);
                    v.trigger_primary_update_action(cx);
                    v.trigger_update_check(cx);
                    assert!(v.execute_update_palette_command(PALETTE_CMD_UPDATE_RESTART, cx));
                    assert!(matches!(
                        rx.try_recv(),
                        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
                    ));
                    assert_eq!(v.update_ui.state, state);
                }
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn update_closed_worker_channel_errors_and_retry_stays_recoverable(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            for state in [
                UpdateState::Idle,
                UpdateState::Available(sample_release("0.2.0", vec![])),
                UpdateState::ReadyToRestart(sample_staged("0.2.0", vec![])),
            ] {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                drop(rx);
                {
                    let store = cx.global_mut::<SharedAppStore>();
                    store.update_action_tx = Some(tx.clone());
                    store.update_poller_started = true;
                }
                v.updater.update_action_tx = Some(tx);
                v.update_ui.state = state;
                v.trigger_primary_update_action(cx);
                for retry in [false, true] {
                    if retry {
                        v.retry_update(cx);
                    }
                    assert!(matches!(
                        v.update_ui.state,
                        UpdateState::Error {
                            retryable: true,
                            ..
                        }
                    ));
                    assert!(!v.updater.update_in_flight);
                    assert!(v.updater.update_action_tx.is_none());
                    assert!(v.update_ui.pending_action.is_none());
                    let store = cx.global::<SharedAppStore>();
                    assert_eq!(store.update_state, v.update_ui.state);
                    assert!(!store.update_in_flight);
                    assert!(store.update_action_tx.is_none());
                }
            }
        });
    })
    .unwrap();
}
