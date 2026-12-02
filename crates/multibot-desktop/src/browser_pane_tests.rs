use super::*;
use gpui_kit::{
    AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, TestAppContext, TestSupportExt, Window, WindowBounds, WindowOptions, component::h_flex,
    div, point, px, size, test::TestWindowExt,
};
use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
use multibot_core::{browser_pane::DEFAULT_SPLIT_RATIO, settings::MultibotSettings};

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
