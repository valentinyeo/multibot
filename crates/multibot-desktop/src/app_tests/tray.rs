use super::*;
use gpui_kit::VisualTestContext;

fn tray_test_view(
    cx: &mut TestAppContext,
    keep: bool,
    icon_ready: bool,
) -> (gpui_kit::AnyWindowHandle, Entity<MultibotView>) {
    let settings = MultibotSettings {
        keep_running_in_tray: keep,
        ..Default::default()
    };
    let opened = open_test_view_with_settings(cx, settings, WindowOptions::default());
    cx.update(|cx| {
        let tray = &cx.global::<SharedAppStore>().tray;
        tray.ready.store(icon_ready, Ordering::SeqCst);
    });
    opened
}

fn closes(handle: gpui_kit::AnyWindowHandle, cx: &mut TestAppContext) -> bool {
    VisualTestContext::from_window(handle, cx).simulate_close()
}

pub(super) fn run_command(
    id: &'static str,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
    cx: &mut TestAppContext,
) {
    cx.update_window(handle, |_, window, cx| {
        let label = view
            .read(cx)
            .build_palette_command_catalog(now_unix_ms())
            .into_iter()
            .find(|command| command.id == id)
            .unwrap()
            .label;
        view.update(cx, |v, _| v.close_palette());
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input(&label, cx);
        window.render_frame(cx);
        assert!(window.find(id).visible(), "Ctrl+K offers {id}");
        window.click(id, cx);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn closing_the_last_window_hides_only_with_the_setting_and_a_working_icon(
    cx: &mut TestAppContext,
) {
    let (handle, view) = tray_test_view(cx, true, true);
    assert!(!closes(handle, cx), "the window hides instead of closing");
    assert_eq!(
        cx.update(|cx| cx.global::<SharedAppStore>().window_count),
        1
    );

    cx.update(|cx| {
        let tray = &cx.global::<SharedAppStore>().tray;
        tray.ready.store(false, Ordering::SeqCst);
    });
    assert!(closes(handle, cx), "no icon means a normal close");

    cx.update(|cx| {
        let tray = &cx.global::<SharedAppStore>().tray;
        tray.ready.store(true, Ordering::SeqCst);
        view.update(cx, |v, cx| v.set_keep_running_in_tray(false, cx));
    });
    assert!(closes(handle, cx), "setting off means a normal close");
}

#[gpui_kit::test]
fn closing_one_of_two_windows_closes_it(cx: &mut TestAppContext) {
    let (first, _view) = tray_test_view(cx, true, true);
    let (second, _second_view) = open_test_view_with_entity(cx);
    assert!(closes(second, cx));
    assert!(closes(first, cx));
}

#[gpui_kit::test]
fn quit_command_really_quits(cx: &mut TestAppContext) {
    let (handle, view) = tray_test_view(cx, true, true);
    run_command("pal-cmd-quit", handle, &view, cx);
    assert!(closes(handle, cx));
}

#[gpui_kit::test]
fn update_restart_is_never_held_back_by_the_tray(cx: &mut TestAppContext) {
    let (handle, _view) = tray_test_view(cx, true, true);
    cx.update(|cx| {
        MultibotView::apply_update_bridge_event_to_app(UpdateBridgeEvent::ApplySucceeded, cx)
    });
    assert!(closes(handle, cx));
}

#[gpui_kit::test]
fn tray_setting_toggles_and_persists_from_settings_and_ctrl_k(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = tray_test_view(cx, false, false);
    let assert_saved = |keep: bool, cx: &mut TestAppContext| {
        cx.update(|cx| {
            assert_eq!(view.read(cx).settings.keep_running_in_tray, keep);
            let store = cx.global::<SharedAppStore>();
            assert_eq!(store.settings.keep_running_in_tray, keep);
        });
        let saved = MultibotSettings::load_from(&path).unwrap();
        assert_eq!(saved.keep_running_in_tray, keep);
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(path.clone());
            v.settings_tab = crate::settings::SettingsTab::General;
            v.set_main_surface(MainSurface::Settings);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("keep-running-in-tray", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_saved(true, cx);

    run_command("pal-cmd-keep-in-tray", handle, &view, cx);
    assert_saved(false, cx);
    run_command("pal-cmd-keep-in-tray", handle, &view, cx);
    assert_saved(true, cx);
}
