use super::*;
use gpui_kit::{
    AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, TestAppContext, TestSupportExt, Window, WindowBounds, WindowOptions, component::h_flex,
    div, point, px, size, test::TestWindowExt,
};
use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
use multibot_core::{
    browser_pane::DEFAULT_SPLIT_RATIO, settings::MultibotSettings, workspaces::now_unix_ms,
};

#[gpui_kit::test]
fn ctrl_k_workspace_browser_profile_persists_and_isolates_only_its_sessions(
    cx: &mut TestAppContext,
) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, WorkspaceStore};
    use multibot_proto::{AgentKind, SessionSummary};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspaces.json");
    let (handle, view) = crate::app::tests::open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (workspace_id, inne_key, other_key) = view.update(cx, |v, cx| {
            let inne = SessionSummary {
                id: "inne-chat".into(),
                title: "inne chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let other = SessionSummary {
                id: "other-chat".into(),
                title: "other chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            v.connection.sessions = vec![inne.clone(), other.clone()];
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("inne", None)
                .unwrap();
            let other_workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("work", None)
                .unwrap();
            let inne_key = v.session_key_for(&inne);
            let other_key = v.session_key_for(&other);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&inne_key, &workspace.id);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&other_key, &other_workspace.id);
            v.open_session_with_tracking(inne, false, cx);
            v.sidebar_state.active_workspace_id = ALL_WORKSPACES_ID.into();
            v.sidebar_state.persist_to_disk = true;
            v.sidebar_state.workspace_path_override = Some(path.clone());
            v.browser.model.toggle(&inne_key);
            v.browser.model.toggle(&other_key);
            assert_eq!(
                v.browser_profile_for_session(&inne_key),
                BrowserProfileSpec::Shared
            );
            (workspace.id, inne_key, other_key)
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Workspace: Use own browser profile", cx);
        window.render_frame(cx);
        assert!(window.find("pal-cmd-ws-browser-profile").visible());
        window.click("pal-cmd-ws-browser-profile", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert!(
            v.sidebar_state
                .workspace_store
                .workspace_by_id(&workspace_id)
                .unwrap()
                .own_browser_profile
        );
        assert!(
            WorkspaceStore::load_from(&path)
                .unwrap()
                .workspace_by_id(&workspace_id)
                .unwrap()
                .own_browser_profile
        );
        assert_eq!(
            v.browser_profile_for_session(&inne_key),
            BrowserProfileSpec::Workspace("inne".into())
        );
        assert_eq!(
            v.browser_profile_for_session(&other_key),
            BrowserProfileSpec::Shared
        );
        assert!(!v.browser.model.is_open(&inne_key));
        assert!(v.browser.model.is_open(&other_key));
        assert!(
            v.notice
                .as_deref()
                .unwrap()
                .contains("inne now uses its own browser profile")
        );

        window.press("ctrl-k", cx);
        window.input("Workspace: Use shared browser profile", cx);
        window.render_frame(cx);
        window.click("pal-cmd-ws-browser-profile", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).browser_profile_for_session(&inne_key),
            BrowserProfileSpec::Shared
        );
        assert!(
            !WorkspaceStore::load_from(&path)
                .unwrap()
                .workspace_by_id(&workspace_id)
                .unwrap()
                .own_browser_profile
        );
        view.update(cx, |v, _| {
            v.sidebar_state
                .workspace_store
                .set_workspace_own_browser_profile(&workspace_id, true);
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&other_key, &workspace_id);
            assert_eq!(
                v.browser_profile_for_session(&other_key),
                BrowserProfileSpec::Workspace("inne".into())
            );
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&other_key, DEFAULT_WORKSPACE_ID);
            assert_eq!(
                v.browser_profile_for_session(&other_key),
                BrowserProfileSpec::Shared
            );
            v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.into();
            assert!(
                !v.build_palette_command_catalog(100)
                    .iter()
                    .any(|command| command.id == "pal-cmd-ws-browser-profile")
            );
        });
    })
    .unwrap();
}

struct SplitWindow(Entity<MultibotView>);

impl Render for SplitWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let split = self.0.update(cx, |view, cx| {
            view.render_chat_browser_split(
                div().size_full().into_any_element(),
                div()
                    .id("test-browser")
                    .test_support()
                    .size_full()
                    .into_any_element(),
                cx,
            )
        });
        h_flex()
            .size_full()
            .child(
                div()
                    .id("test-sidebar")
                    .test_support()
                    .w(px(240.))
                    .h_full()
                    .flex_shrink_0(),
            )
            .child(split)
    }
}

#[gpui_kit::test]
fn browser_pane_chat_link_routes_to_open_pane_and_externally_when_closed(cx: &mut TestAppContext) {
    let (handle, view) = crate::app::tests::open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        crate::external_url::take_opened_urls();
        let key = view.update(cx, |view, cx| {
            view.main_surface = crate::state::MainSurface::Chat;
            view.selection.selected_session = Some(multibot_proto::SessionSummary {
                id: "link-chat".into(),
                agent: multibot_proto::AgentKind::Claude,
                ..Default::default()
            });
            view.history.messages = vec![multibot_proto::ChatMessage {
                id: "link-message".into(),
                role: multibot_proto::MessageRole::Assistant,
                text: "[Browser](https://example.com/clicked)".into(),
                ..Default::default()
            }];
            let key = view.session_key_for(view.selection.selected_session.as_ref().unwrap());
            assert!(view.browser.model.toggle(&key));
            cx.notify();
            key
        });
        window.render_frame(cx);
        window.click_at("msg-bubble-0", point(px(24.), px(20.)), cx);
        assert_eq!(
            view.read(cx)
                .browser
                .model
                .tab(&key)
                .unwrap()
                .url
                .as_deref(),
            Some("https://example.com/clicked")
        );
        assert!(crate::external_url::take_opened_urls().is_empty());

        view.update(cx, |view, cx| {
            assert!(!view.browser.model.toggle(&key));
            view.browser
                .model
                .set_url(&key, "https://saved.example".into());
            cx.notify();
        });
        window.render_frame(cx);
        window.click_at("msg-bubble-0", point(px(24.), px(20.)), cx);
        assert_eq!(
            crate::external_url::take_opened_urls(),
            ["https://example.com/clicked"]
        );
        assert_eq!(
            view.read(cx)
                .browser
                .model
                .tab(&key)
                .unwrap()
                .url
                .as_deref(),
            Some("https://saved.example")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn browser_pane_web_routing_validates_urls_and_only_handles_the_active_chat(
    cx: &mut TestAppContext,
) {
    let (_, view) = crate::app::tests::open_test_view_with_entity(cx);
    view.update(cx, |view, cx| {
        crate::external_url::take_opened_urls();
        view.main_surface = crate::state::MainSurface::Chat;
        view.selection.selected_session = Some(multibot_proto::SessionSummary {
            id: "link-chat".into(),
            agent: multibot_proto::AgentKind::Claude,
            ..Default::default()
        });
        let key = view.session_key_for(view.selection.selected_session.as_ref().unwrap());
        assert!(view.browser.model.toggle(&key));
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "chrome://settings",
            "about:blank",
        ] {
            assert!(!view.open_web_url(url, cx));
        }
        assert!(view.browser.model.tab(&key).unwrap().url.is_none());
        assert!(crate::external_url::take_opened_urls().is_empty());
        assert!(view.open_web_url("http://example.com/inside", cx));
        assert!(crate::external_url::take_opened_urls().is_empty());
        view.selection.selected_session.as_mut().unwrap().id = "other-chat".into();
        assert!(!view.open_web_url("https://example.com/outside", cx));
        assert_eq!(
            crate::external_url::take_opened_urls(),
            ["https://example.com/outside"]
        );
        assert_eq!(
            view.browser.model.tab(&key).unwrap().url.as_deref(),
            Some("http://example.com/inside")
        );
    });
}

#[gpui_kit::test]
fn browser_pane_open_pane_never_falls_back_to_the_external_browser(cx: &mut TestAppContext) {
    let (_, view) = crate::app::tests::open_test_view_with_entity(cx);
    view.update(cx, |view, cx| {
        crate::external_url::take_opened_urls();
        view.main_surface = crate::state::MainSurface::Chat;
        view.selection.selected_session = Some(multibot_proto::SessionSummary {
            id: "link-chat".into(),
            agent: multibot_proto::AgentKind::Claude,
            ..Default::default()
        });
        let key = view.session_key_for(view.selection.selected_session.as_ref().unwrap());
        assert!(view.browser.model.toggle(&key));
        // An open pane owns the click; only a failed tab hands it to the system browser.
        assert!(crate::app::MultibotView::link_stays_in_pane(true, false));
        assert!(!crate::app::MultibotView::link_stays_in_pane(true, true));
        assert!(!crate::app::MultibotView::link_stays_in_pane(false, false));
        for url in [
            "https://example.com/clicked",
            "http://example.com/second",
            "https://example.com/third?x=1",
        ] {
            assert!(view.open_web_url(url, cx));
        }
        assert!(crate::external_url::take_opened_urls().is_empty());
        assert_eq!(
            view.browser.model.tab(&key).unwrap().url.as_deref(),
            Some("https://example.com/third?x=1")
        );
    });
}

#[gpui_kit::test]
fn browser_pane_drag_layout_clamps_resets_and_saves(cx: &mut TestAppContext) {
    let (_, view) = crate::app::tests::open_test_view_with_entity(cx);
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1440.), px(900.)),
                ))),
                ..Default::default()
            },
            |_, cx| cx.new(|_| SplitWindow(view.clone())),
        )
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let sidebar = window.find("test-sidebar").bounds().size.width;
        let initial_browser = window.find("test-browser").bounds().size.width;
        let initial_chat = window.find("browser-split-chat").bounds().size.width;
        let start = window.find("browser-split-divider").bounds().center();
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
        assert!(view.read(cx).browser.browser_split_dragging);
        assert_eq!(
            view.read(cx).settings.browser_split_ratio,
            None,
            "movement must not save settings"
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
        assert!(window.find("test-browser").bounds().size.width > initial_browser);
        assert!(window.find("browser-split-chat").bounds().size.width < initial_chat);
        assert_eq!(window.find("test-sidebar").bounds().size.width, sidebar);
        let wider_browser = window.find("test-browser").bounds().size.width;
        let narrower_chat = window.find("browser-split-chat").bounds().size.width;
        let start = window.find("browser-split-divider").bounds().center();
        window.drag(start, start + point(px(240.), px(0.)), cx);
        window.render_frame(cx);
        assert!(window.find("test-browser").bounds().size.width < wider_browser);
        assert!(window.find("browser-split-chat").bounds().size.width > narrower_chat);
        assert_eq!(window.find("test-sidebar").bounds().size.width, sidebar);
        for target_x in [0., 1439.] {
            let start = window.find("browser-split-divider").bounds().center();
            window.drag(start, point(px(target_x), start.y), cx);
            window.render_frame(cx);
            assert!(window.find("test-browser").bounds().size.width >= px(280.));
            assert!(window.find("browser-split-chat").bounds().size.width >= px(280.));
            assert_eq!(window.find("test-sidebar").bounds().size.width, sidebar);
            let v = view.read(cx);
            assert!(!v.browser.browser_split_dragging);
            assert_eq!(
                v.settings.browser_split_ratio,
                Some(v.browser.model.split_ratio)
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        view.read(cx).settings.save_to(&path).unwrap();
        assert_eq!(
            MultibotSettings::load_from(&path)
                .unwrap()
                .browser_split_ratio,
            Some(view.read(cx).browser.model.split_ratio)
        );
        window.double_click("browser-split-divider", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).browser.model.split_ratio, DEFAULT_SPLIT_RATIO);
        assert_eq!(
            view.read(cx).settings.browser_split_ratio,
            Some(DEFAULT_SPLIT_RATIO)
        );
        assert_eq!(window.find("test-sidebar").bounds().size.width, sidebar);
    })
    .unwrap();
}

#[test]
fn browser_pane_saved_ratio_loads_and_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let settings = MultibotSettings {
        browser_split_ratio: Some(0.7),
        ..Default::default()
    };
    settings.save_to(&path).unwrap();
    let loaded = MultibotSettings::load_from(&path).unwrap();
    assert_eq!(
        DesktopBrowserPane::with_split_ratio(loaded.browser_split_ratio)
            .model
            .split_ratio,
        0.7
    );
    assert_eq!(
        DesktopBrowserPane::with_split_ratio(Some(9.))
            .model
            .split_ratio,
        0.8
    );
    assert_eq!(
        DesktopBrowserPane::with_split_ratio(Some(f32::NAN))
            .model
            .split_ratio,
        DEFAULT_SPLIT_RATIO
    );
    assert_eq!(
        DesktopBrowserPane::with_split_ratio(None).model.split_ratio,
        DEFAULT_SPLIT_RATIO
    );
}

fn seed_two_open_browser_sessions(
    v: &mut MultibotView,
    cx: &mut Context<MultibotView>,
) -> (String, String) {
    use multibot_proto::{AgentKind, SessionSummary};
    let one = SessionSummary {
        id: "browser-one".into(),
        title: "Browser One".into(),
        agent: AgentKind::Claude,
        ..Default::default()
    };
    let two = SessionSummary {
        id: "browser-two".into(),
        title: "Browser Two".into(),
        agent: AgentKind::Claude,
        ..Default::default()
    };
    v.connection.sessions = vec![one.clone(), two.clone()];
    let k1 = v.session_key_for(&one);
    let k2 = v.session_key_for(&two);
    assert!(v.browser.model.toggle(&k1));
    assert!(v.browser.model.toggle(&k2));
    v.browser
        .model
        .set_url(&k1, "https://clickblades.com.au/products/mower".into());
    v.browser
        .model
        .set_url(&k2, "https://docs.example.com/guide?x=1".into());
    v.sync_open_browsers_to_shared(cx);
    (k1, k2)
}

#[gpui_kit::test]
fn ctrl_k_lists_browser_close_all_and_open_sessions_with_live_count(
    cx: &mut TestAppContext,
) {
    use crate::palette::PaletteMode;
    use multibot_core::workspaces::PaletteRow;
    let (handle, view) = crate::app::tests::open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            seed_two_open_browser_sessions(v, cx);
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("browser", cx);
        window.render_frame(cx);
        assert!(window.find("pal-cmd-browser-close-all").visible());
        assert!(window.find("pal-cmd-browser-open-sessions").visible());
        let rows = view.read_with(cx, |v, _| v.build_palette_rows("browser", now_unix_ms()));
        assert!(rows.iter().any(|row| matches!(
            row,
            PaletteRow::Command { id, label, .. }
                if id == "pal-cmd-browser-close-all"
                    && label == "Browser: Close all browser windows (2)"
        )));
        assert!(rows.iter().any(|row| matches!(
            row,
            PaletteRow::Command { id, label, .. }
                if id == "pal-cmd-browser-open-sessions"
                    && label == "Browser: Open browser sessions (2)"
        )));
        assert_eq!(view.read(cx).palette_state.mode, PaletteMode::Global);
    })
    .unwrap();
}

#[gpui_kit::test]
fn browser_open_sessions_picker_lists_sessions_and_jumps_to_chosen_session(
    cx: &mut TestAppContext,
) {
    use crate::palette::PaletteMode;
    use crate::state::{ActiveModal, MainSurface};
    use multibot_core::workspaces::PaletteRow;
    let (handle, view) = crate::app::tests::open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let (k1, k2) = view.update(cx, |v, cx| seed_two_open_browser_sessions(v, cx));
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Browser: Open browser sessions", cx);
        window.render_frame(cx);
        assert!(window.find("pal-cmd-browser-open-sessions").visible());
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::OpenBrowserSessions
        );
        let rows = view.read_with(cx, |v, _| v.build_palette_rows("", now_unix_ms()));
        assert_eq!(rows.len(), 3);
        assert!(matches!(
            &rows[0],
            PaletteRow::Command { id, label, .. }
                if id == "pal-open-browsers-close-all"
                    && label == "Close all browser windows (2)"
        ));
        assert!(rows.iter().any(|row| matches!(
            row,
            PaletteRow::Command { id, label, chord, .. }
                if id == &format!("pal-open-browser-session:{k1}")
                    && label == "Browser One"
                    && chord == "clickblades.com.au/products/mower"
        )));
        assert!(rows.iter().any(|row| matches!(
            row,
            PaletteRow::Command { id, label, chord, .. }
                if id == &format!("pal-open-browser-session:{k2}")
                    && label == "Browser Two"
                    && chord == "docs.example.com/guide"
        )));
        window.render_frame(cx);
        assert!(window.find("pal-open-browsers-close-all").visible());
        assert!(
            window
                .find(format!("pal-open-browser-session:{k2}"))
                .visible()
        );
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::None);
        assert_eq!(v.palette_state.mode, PaletteMode::Global);
        assert_eq!(v.main_surface, MainSurface::Chat);
        assert_eq!(
            v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
            Some("browser-two")
        );
        assert!(v.browser.model.is_open(&k1));
        assert!(v.browser.model.is_open(&k2));
    })
    .unwrap();
}

#[gpui_kit::test]
fn browser_close_all_closes_local_and_sibling_window_panes_and_syncs_seq(
    cx: &mut TestAppContext,
) {
    use crate::state::SharedAppStore;
    let (handle_a, view_a) = crate::app::tests::open_test_view_with_entity(cx);
    let (handle_b, view_b) = crate::app::tests::open_test_view_with_entity(cx);
    cx.update_window(handle_a, |_, window_a, cx| {
        view_a.update(cx, |v, cx| {
            assert!(v.browser.model.toggle("local:claude:window-a-one"));
            assert!(v.browser.model.toggle("local:claude:window-a-two"));
            v.browser
                .model
                .set_url("local:claude:window-a-one", "https://one.example/a".into());
            v.sync_open_browsers_to_shared(cx);
        });
        window_a.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle_b, |_, window_b, cx| {
        view_b.update(cx, |v, cx| {
            assert!(v.browser.model.toggle("local:claude:window-b-browser"));
            v.sync_open_browsers_to_shared(cx);
        });
        window_b.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| view_a.read(cx).all_open_browser_sessions().len()),
        3
    );

    let seq_before = cx.update(|cx| cx.global::<SharedAppStore>().browser_close_all_seq);
    cx.update_window(handle_a, |_, window_a, cx| {
        window_a.render_frame(cx);
        window_a.press("ctrl-k", cx);
        window_a.input("Browser: Close all browser windows", cx);
        window_a.render_frame(cx);
        assert!(window_a.find("pal-cmd-browser-close-all").visible());
        window_a.click("pal-cmd-browser-close-all", cx);
        window_a.render_frame(cx);
        let v = view_a.read(cx);
        assert_eq!(v.notice.as_deref(), Some("Closed 3 browser windows."));
        assert_eq!(v.browser.model.open_sessions().count(), 0);
        assert_eq!(v.active_modal, crate::state::ActiveModal::None);
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.browser_close_all_seq, seq_before + 1);
        assert!(
            store
                .open_browser_sessions
                .get(&v.sync.view_id)
                .is_none()
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle_b, |_, window_b, cx| {
        window_b.render_frame(cx);
        let v = view_b.read(cx);
        assert_eq!(v.browser.model.open_sessions().count(), 0);
        assert_eq!(
            v.last_browser_close_all_seq,
            cx.global::<SharedAppStore>().browser_close_all_seq
        );
        assert!(
            cx.global::<SharedAppStore>()
                .open_browser_sessions
                .get(&v.sync.view_id)
                .is_none()
        );
    })
    .unwrap();
    assert_eq!(
        cx.update(|cx| cx.global::<SharedAppStore>().browser_close_all_seq),
        seq_before + 1
    );
}
