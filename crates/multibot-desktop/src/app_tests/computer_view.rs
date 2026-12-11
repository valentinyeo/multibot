use super::*;
use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point};

#[gpui_kit::test]
fn daily_driver_shell_and_computer_view_share_the_split(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = make_session("split-shell", AgentKind::Shell, "Split Shell", false);
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        let full_width = window.find("server-shell-panel").bounds().size.width;
        window.press("ctrl-k", cx);
        window.input("Toggle Computer View", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).embedded_shell_visible());
        assert!(window.find("computer-header").visible());
        let shell = window.find("server-shell-panel").bounds();
        let computer = window.find("computer-pane").bounds();
        assert!(shell.size.width < full_width);
        assert!(shell.right() <= computer.left() + px(1.0));
        let input = view.read(cx).computer.open().unwrap().url_input.clone();
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
        window.input("https://example.com", cx);
        assert_eq!(input.read(cx).value(), "https://example.com");
        window.render_frame(cx);
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
        window.click("computer-close", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).computer.is_open());
        assert!(view.read(cx).embedded_shell_visible());
        assert_eq!(
            window.find("server-shell-panel").bounds().size.width,
            full_width
        );
        assert!(
            view.read(cx)
                .chat_state
                .focus_handle
                .as_ref()
                .unwrap()
                .is_focused(window)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_starts_closed_and_owns_no_backend(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Hard Invariant #4: a closed pane owns no backend, no webview and no layout.
        let computer = &view.read(cx).computer;
        assert!(!computer.is_open());
        assert_eq!(computer.backend_handle_count(), 0);
        assert!(computer.backend().is_none());
        assert_computer_view_unmounted(window);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_offers_toggle_computer_view_and_opens_the_pane(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);

        let catalog = view.read(cx).build_palette_command_catalog(now_unix_ms());
        let entry = catalog
            .iter()
            .find(|c| c.id == "pal-cmd-toggle-computer-view")
            .expect("Ctrl+K must offer 'Toggle Computer View'");
        assert_eq!(entry.label, "Toggle Computer View");
        // No new chord: the palette row is the entry point, by design.
        assert!(entry.chord.is_empty());
        assert!(entry.aliases.iter().any(|alias| alias == "vnc"));

        view.update(cx, |v, cx| {
            v.execute_palette_row(
                PaletteRow::Command {
                    id: "pal-cmd-toggle-computer-view".into(),
                    label: "Toggle Computer View".into(),
                    chord: String::new(),
                    category: PaletteCategory::LookAndSettings,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                },
                now_unix_ms(),
                Some(window),
                cx,
            );
        });
        window.render_frame(cx);

        let computer = &view.read(cx).computer;
        assert!(computer.is_open());
        // The pane opens on the connect prompt, so it holds no backend yet.
        assert_eq!(computer.backend_handle_count(), 0);
        assert!(window.try_find("computer-pane").is_some());
        assert!(window.try_find("computer-header").is_some());
        assert!(window.try_find("computer-url-input").is_some());
        assert!(window.try_find("computer-connect-prompt").is_some());
        for control in ["computer-reload", "computer-external", "computer-close"] {
            assert!(window.try_find(control).is_some(), "missing {control}");
        }
        assert_eq!(
            window.find("computer-status").value(),
            Some("Enter a URL to start")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn closing_computer_view_destroys_the_backend_and_restores_the_chat(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).computer.is_open());
        // The pane takes real horizontal space, so the centred header pill sits left
        // of where it sits without the pane.
        let pill_x_open = window.find("header-title-pill").bounds().origin.x;

        view.update(cx, |v, cx| {
            v.computer
                .open()
                .unwrap()
                .url_input
                .update(cx, |state, cx| {
                    state.set_value("http://localhost:6080", window, cx);
                });
            v.connect_computer_view_with_window(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).computer.backend_handle_count(), 1);
        assert_eq!(
            view.read(cx)
                .computer
                .open()
                .map(|open| open.status.clone()),
            Some(crate::computer_view::ComputerStatus::Loaded)
        );

        window.click("computer-close", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).computer.is_open());
        assert_eq!(view.read(cx).computer.backend_handle_count(), 0);
        assert_computer_view_unmounted(window);
        // The chat column gets its full width back.
        let pill_x_closed = window.find("header-title-pill").bounds().origin.x;
        assert!(
            pill_x_closed > pill_x_open,
            "closing the pane must widen the chat (pill x {pill_x_closed:?} vs {pill_x_open:?})"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_rejects_a_dangerous_url_without_starting_a_backend(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
        });
        window.render_frame(cx);
        for bad in [
            "javascript:alert(1)",
            "file:///c:/windows/system32/calc.exe",
            "data:text/html,x",
        ] {
            view.update(cx, |v, cx| {
                v.computer
                    .open()
                    .unwrap()
                    .url_input
                    .update(cx, |state, cx| {
                        state.set_value(bad, window, cx);
                    });
                v.connect_computer_view_with_window(window, cx);
            });
            window.render_frame(cx);
            let computer = &view.read(cx).computer;
            assert_eq!(
                computer.backend_handle_count(),
                0,
                "{bad} must not start a backend"
            );
            assert!(matches!(
                computer.open().map(|open| open.status.clone()),
                Some(crate::computer_view::ComputerStatus::Failed(_))
            ));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn reopening_computer_view_offers_the_last_url_without_starting_a_backend(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
            v.computer
                .open()
                .unwrap()
                .url_input
                .update(cx, |state, cx| {
                    state.set_value("https://vnc.example.com:6080", window, cx);
                });
            v.connect_computer_view_with_window(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).computer.backend_handle_count(), 1);
        view.update(cx, |v, cx| {
            v.close_computer_view(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).computer.backend_handle_count(), 0);

        // Reopening offers the same address but starts nothing: remembering an
        // address is not permission to launch a browser.
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
        });
        window.render_frame(cx);
        let computer = &view.read(cx).computer;
        assert_eq!(computer.backend_handle_count(), 0);
        assert_eq!(
            computer
                .open()
                .map(|open| open.url_input.read(cx).value().to_string()),
            Some("https://vnc.example.com:6080".to_string())
        );
        assert!(matches!(
            computer.open().map(|open| open.status.clone()),
            Some(crate::computer_view::ComputerStatus::NeedsUrl)
        ));
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_url_enter_connects_on_first_launch(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        window.input("localhost:6080", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let open = view.read(cx).computer.open().unwrap();
        assert_eq!(open.status, crate::computer_view::ComputerStatus::Loaded);
        assert!(open.backend_live());
        assert_eq!(open.url.as_ref().unwrap().as_str(), "http://localhost:6080");
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_url_escape_closes_live_backend(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
            v.computer
                .open()
                .unwrap()
                .url_input
                .update(cx, |input, cx| {
                    input.set_value("localhost:6080", window, cx);
                });
            v.connect_computer_view_with_window(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).computer.backend_handle_count(), 1);
        let input = view.read(cx).computer.open().unwrap().url_input.clone();
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!view.read(cx).computer.is_open());
        assert_eq!(view.read(cx).computer.backend_handle_count(), 0);
        assert_computer_view_unmounted(window);
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_escape_closes_palette_first(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(view.read(cx).computer.is_open());
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_settings_tears_down_and_open_returns_to_chat(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
            v.computer
                .open()
                .unwrap()
                .url_input
                .update(cx, |input, cx| {
                    input.set_value("localhost:6080", window, cx);
                });
            v.connect_computer_view_with_window(window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).computer.open().unwrap().backend_live());
        view.update(cx, |v, cx| {
            v.set_main_surface(MainSurface::Settings);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!view.read(cx).computer.is_open());
        assert_eq!(view.read(cx).computer.backend_handle_count(), 0);
        assert_computer_view_unmounted(window);
        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        assert!(window.find("computer-pane").visible());
        assert_eq!(view.read(cx).computer.backend_handle_count(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_reload_connects_without_a_live_backend(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
            v.computer
                .open()
                .unwrap()
                .url_input
                .update(cx, |input, cx| {
                    input.set_value("localhost:6080", window, cx);
                });
        });
        window.render_frame(cx);
        window.click("computer-reload", cx);
        window.render_frame(cx);
        let open = view.read(cx).computer.open().unwrap();
        assert_eq!(open.status, crate::computer_view::ComputerStatus::Loaded);
        assert!(open.backend_live());
        assert_eq!(open.url.as_ref().unwrap().as_str(), "http://localhost:6080");
        window.click("computer-reload", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).computer.backend_handle_count(), 1);
        assert_eq!(
            view.read(cx).computer.open().unwrap().status,
            crate::computer_view::ComputerStatus::Loaded
        );
    })
    .unwrap();
}

#[cfg(not(target_os = "windows"))]
#[gpui_kit::test]
fn computer_view_stale_connects_never_install_a_backend(cx: &mut TestAppContext) {
    use crate::computer_view::{ComputerStatus, normalise_user_input};
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let url = normalise_user_input("localhost:6080").unwrap();
        view.update(cx, |v, cx| {
            // Closing mid-connect cancels it, even once the pane is open again.
            v.open_computer_view(window, cx);
            let closed = v.begin_computer_connect();
            assert_eq!(
                v.computer.open().unwrap().status,
                ComputerStatus::Connecting
            );
            v.close_computer_view(window, cx);
            assert!(!v.finish_preview_connect(closed, url.clone()));
            assert!(!v.computer.is_open());
            v.open_computer_view(window, cx);
            assert!(!v.finish_preview_connect(closed, url.clone()));
            assert_eq!(v.computer.backend_handle_count(), 0);
            assert_eq!(v.computer.open().unwrap().status, ComputerStatus::NeedsUrl);

            // A newer connect supersedes an older one still in flight.
            let first = v.begin_computer_connect();
            let second = v.begin_computer_connect();
            assert!(!v.finish_preview_connect(first, url.clone()));
            assert_eq!(v.computer.backend_handle_count(), 0);
            assert!(v.finish_preview_connect(second, url.clone()));
            let open = v.computer.open().unwrap();
            assert_eq!(open.status, ComputerStatus::Loaded);
            assert!(open.backend_live());
            assert_eq!(open.url.as_ref().unwrap().as_str(), "http://localhost:6080");
            assert_eq!(
                v.last_computer_url.as_ref().map(|url| url.as_str()),
                Some("http://localhost:6080")
            );
        });
    })
    .unwrap();
}

#[cfg(not(target_os = "windows"))]
#[gpui_kit::test]
fn computer_view_teardown_drops_the_backend_after_the_handler(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.open_computer_view(window, cx);
            v.computer
                .open()
                .unwrap()
                .url_input
                .update(cx, |input, cx| {
                    input.set_value("localhost:6080", window, cx);
                });
            v.connect_computer_view_with_window(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).computer.backend_handle_count(), 1);
        // Leaving chat has no `Context`, so the backend is parked, not dropped in place.
        view.update(cx, |v, _| v.set_main_surface(MainSurface::Settings));
        assert!(!view.read(cx).computer.is_open());
        assert_eq!(view.read(cx).retired_computer_backends.len(), 1);
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);
        assert_eq!(view.read(cx).retired_computer_backends.len(), 0);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn computer_view_drag_layout_clamps_resets_and_saves(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_settings(
        cx,
        MultibotSettings::default(),
        gpui_kit::WindowOptions {
            window_bounds: Some(gpui_kit::WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(1440.), px(900.)),
            ))),
            ..Default::default()
        },
    );
    cx.update_window(handle, |_, window, cx| {
        let session = make_session("split-computer", AgentKind::Claude, "Split Chat", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.find("computer-split-divider").visible());
        let sidebar = window.find("sidebar-open").bounds().size.width;
        let initial_pane = window.find("computer-pane").bounds().size.width;
        let initial_chat = window.find("computer-split-chat").bounds().size.width;
        let start = window.find("computer-split-divider").bounds().center();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        let target = start - point(px(140.), px(0.));
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: target,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(view.read(cx).computer_split.dragging);
        assert_eq!(
            view.read(cx).settings.computer_split_ratio,
            None,
            "moving the divider must not save settings"
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: target,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find("computer-pane").bounds().size.width > initial_pane);
        assert!(
            window.find("computer-split-chat").bounds().size.width < initial_chat
        );
        assert_eq!(window.find("sidebar-open").bounds().size.width, sidebar);
        let wider_pane = window.find("computer-pane").bounds().size.width;
        let narrower_chat = window.find("computer-split-chat").bounds().size.width;
        let start = window.find("computer-split-divider").bounds().center();
        window.drag(start, start + point(px(240.), px(0.)), cx);
        window.render_frame(cx);
        assert!(window.find("computer-pane").bounds().size.width < wider_pane);
        assert!(window.find("computer-split-chat").bounds().size.width > narrower_chat);
        assert_eq!(window.find("sidebar-open").bounds().size.width, sidebar);
        for target_x in [0., 1439.] {
            let start = window.find("computer-split-divider").bounds().center();
            window.drag(start, point(px(target_x), start.y), cx);
            window.render_frame(cx);
            assert!(
                window.find("computer-pane").bounds().size.width
                    >= px(multibot_core::browser_pane::MIN_BROWSER_SPLIT_PANE_PX - 0.5)
            );
            assert!(
                window.find("computer-split-chat").bounds().size.width
                    >= px(multibot_core::browser_pane::MIN_BROWSER_SPLIT_PANE_PX - 0.5)
            );
            assert_eq!(window.find("sidebar-open").bounds().size.width, sidebar);
            let v = view.read(cx);
            assert!(!v.computer_split.dragging);
            assert_eq!(
                v.settings.computer_split_ratio,
                Some(v.computer_split.ratio)
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        view.read(cx).settings.save_to(&path).unwrap();
        assert_eq!(
            MultibotSettings::load_from(&path)
                .unwrap()
                .computer_split_ratio,
            Some(view.read(cx).computer_split.ratio)
        );
        window.double_click("computer-split-divider", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).computer_split.ratio,
            multibot_core::browser_pane::DEFAULT_SPLIT_RATIO
        );
        assert_eq!(
            view.read(cx).settings.computer_split_ratio,
            Some(multibot_core::browser_pane::DEFAULT_SPLIT_RATIO)
        );
        assert_eq!(window.find("sidebar-open").bounds().size.width, sidebar);
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_close_cancels_active_drag(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let session = make_session("drag-close", AgentKind::Claude, "Drag Close", false);
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![session.clone()];
            v.select_session(session, cx);
        });
        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        window.render_frame(cx);
        let start = window.find("computer-split-divider").bounds().center();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(view.read(cx).computer_split.dragging);
        // Closing mid-drag must hand the mouse back and leave no divider behind.
        view.update(cx, |v, cx| v.close_computer_view(window, cx));
        window.render_frame(cx);
        assert!(!view.read(cx).computer_split.dragging);
        assert_computer_view_unmounted(window);
    })
    .unwrap();
}

#[gpui_kit::test]
fn computer_view_is_per_session_and_auto_reopens_on_return(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let session_a = make_session("per-session-a", AgentKind::Claude, "Session A", false);
        let session_b = make_session("per-session-b", AgentKind::Claude, "Session B", false);
        let key_a = view.update(cx, |v, cx| {
            v.connection.sessions = vec![session_a.clone(), session_b.clone()];
            v.select_session(session_a.clone(), cx);
            v.session_key_for(&session_a)
        });
        let key_b = view.update(cx, |v, _| v.session_key_for(&session_b));
        assert_ne!(key_a, key_b);

        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_computer_view(window, cx));
        window.render_frame(cx);
        assert!(view.read(cx).computer.is_open());
        assert!(window.find("computer-pane").visible());
        view.update(cx, |v, cx| {
            v.computer
                .open()
                .unwrap()
                .url_input
                .update(cx, |input, cx| {
                    input.set_value("localhost:6080", window, cx);
                });
            v.connect_computer_view_with_window(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(view.read(cx).computer.backend_handle_count(), 1);
        assert!(
            view.read(cx).computer_open_sessions.contains(&key_a),
            "opening Computer View must remember session A"
        );

        // Session B never opened the pane, so it gets a clean full-width chat with no
        // live backend, while session A keeps its preference.
        view.update(cx, |v, cx| v.select_session(session_b.clone(), cx));
        window.render_frame(cx);
        assert!(!view.read(cx).computer.is_open());
        assert_eq!(view.read(cx).computer.backend_handle_count(), 0);
        assert_computer_view_unmounted(window);
        assert!(
            view.read(cx).computer_open_sessions.contains(&key_a),
            "leaving a session must not forget that it had Computer View open"
        );

        // Back on session A the pane comes back on the same frame, without dragging the
        // keyboard into the URL bar.
        view.update(cx, |v, cx| v.select_session(session_a.clone(), cx));
        window.render_frame(cx);
        assert!(view.read(cx).computer.is_open());
        assert!(window.find("computer-pane").visible());
        let url_input = view.read(cx).computer.open().unwrap().url_input.clone();
        assert!(
            !url_input.read(cx).focus_handle(cx).is_focused(window),
            "auto-restoring must leave focus out of the URL bar"
        );

        // Leaving the chat column for Inbox or Settings still destroys the backend and
        // still keeps session A's preference.
        for surface in [MainSurface::Inbox, MainSurface::Settings] {
            view.update(cx, |v, cx| {
                v.set_main_surface(surface);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(
                !view.read(cx).computer.is_open(),
                "{surface:?} must hold no Computer View"
            );
            assert_eq!(view.read(cx).computer.backend_handle_count(), 0);
            assert_computer_view_unmounted(window);
            assert!(view.read(cx).computer_open_sessions.contains(&key_a));

            view.update(cx, |v, cx| {
                v.set_main_surface(MainSurface::Chat);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(
                view.read(cx).computer.is_open(),
                "returning from {surface:?} must reopen session A's Computer View"
            );
            assert!(window.find("computer-pane").visible());
        }
        // An explicit close drops the preference, so a later return stays closed.
        window.click("computer-close", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).computer.is_open());
        assert_computer_view_unmounted(window);
        assert!(
            !view.read(cx).computer_open_sessions.contains(&key_a),
            "an explicit close must forget session A's preference"
        );

        view.update(cx, |v, cx| v.select_session(session_b.clone(), cx));
        window.render_frame(cx);
        view.update(cx, |v, cx| v.select_session(session_a.clone(), cx));
        window.render_frame(cx);
        assert!(!view.read(cx).computer.is_open());
        assert_computer_view_unmounted(window);
    })
    .unwrap();
}
