use super::*;

#[gpui_kit::test]
fn fold_setting_toggles_and_persists_from_settings_and_ctrl_k(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_test_view_with_entity(cx);
    let assert_saved = |fold: bool, cx: &mut TestAppContext| {
        cx.update(|cx| {
            assert_eq!(view.read(cx).settings.fold_old_background_updates, fold);
            let store = cx.global::<SharedAppStore>();
            assert_eq!(store.settings.fold_old_background_updates, fold);
        });
        let saved = MultibotSettings::load_from(&path).unwrap();
        assert_eq!(saved.fold_old_background_updates, fold);
    };

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.settings.fold_old_background_updates, "on by default");
            v.update_ui.settings_path_override = Some(path.clone());
            v.settings_tab = crate::settings::SettingsTab::General;
            v.set_main_surface(MainSurface::Settings);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("fold-old-background-updates", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_saved(false, cx);

    super::tray::run_command("pal-cmd-fold-updates", handle, &view, cx);
    assert_saved(true, cx);
}
