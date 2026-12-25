use super::*;

#[gpui_kit::test]
fn wave1_general_preferences_control_send_key_and_queue_delivery(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut rx) = mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        let session = make_session("prefs", AgentKind::Claude, "Preferences", true);
        {
            let store = cx.global_mut::<SharedAppStore>();
            store.daemon_tx = Some(tx.clone());
            store.sessions = vec![session.clone()];
            store.bump_revision();
        }
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.selection.selected_session = Some(session);
        });
        window.render_frame(cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.render_frame(cx);
        for _ in 0..20 {
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(
                view.read(cx)
                    .focus
                    .settings_focus_handle
                    .contains_focused(window, cx)
            );
        }
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("prompt-input", cx);
        window.input("Send now", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(rx.try_recv().is_err());
        assert_eq!(view.read(cx).outbox.chat_outbox.entries[0].text, "Send now");
        view.update(cx, |v, cx| {
            v.settings.queue_while_working = true;
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Wait for agent", window, cx)
            });
        });
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(rx.try_recv().is_err());
        assert_eq!(
            view.read(cx).outbox.chat_outbox.entries[1].text,
            "Wait for agent"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn dev_stats_warning_starts_compact_and_toggles_in_both_sidebar_modes(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.gpu_report = multibot_gpu::parse_gpu_report("MODE\tauto_integrated\nACTIVE\t00000000:00012345\t10de\t2684\t128\t0\tNVIDIA Test GPU\n");
            v.footprint_label = "120.5 MB · 2.2% CPU".into();
            v.connection.connection_status = "3/3 hosts · 106 sessions".into();
        });
        for mode in [SidebarMode::Open, SidebarMode::Collapsed] {
            view.update(cx, |v, cx| v.set_sidebar_mode_synced(mode, cx));
            window.render_frame(cx);
            assert!(!view.read(cx).sidebar_state.dev_stats_expanded);
            assert!(window.try_find("dev-stats-details").is_none());
            assert!(window.find("gpu-status-card").bounds().size.height <= px(26.0));
            window.click("gpu-status-card", cx);
            window.render_frame(cx);
            for id in ["dev-stats-details", "dev-stats-gpu", "dev-stats-footprint", "dev-stats-connection"] {
                assert!(window.try_find(id).is_some(), "missing {id}");
            }
            let text = gpui_kit::base::test_support::texts(window).iter().map(|t| t.text().to_string()).collect::<Vec<_>>().join(" ");
            assert!(text.contains("GPU: NVIDIA Test GPU (NVIDIA — Manual)"));
            assert!(text.contains("120.5 MB"));
            assert!(text.contains("2.2% CPU"));
            assert!(text.contains("3/3 hosts"));
            assert!(text.contains("106 sessions"));
            assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
            window.click("gpu-status-card", cx);
            window.render_frame(cx);
            assert!(window.try_find("dev-stats-details").is_none());
            window.click("gpu-status-card", cx);
            window.render_frame(cx);
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).sidebar_state.dev_stats_expanded);
            assert!(window.try_find("dev-stats-details").is_none());
            assert_eq!(view.read(cx).main_surface, MainSurface::Chat);
        }
    }).unwrap();
}

#[gpui_kit::test]
fn settings_local_host_connect_and_disconnect_toggle_enable_local_host(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("settings.json");
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.settings.enable_local_host = false;
            v.update_ui.settings_path_override = Some(settings_path.clone());
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-hosts", cx);
        window.render_frame(cx);
        assert!(window.try_find("connect-local").is_some());
        assert!(window.try_find("disconnect-local").is_none());

        window.click("connect-local", cx);
        window.render_frame(cx);
        assert!(view.read(cx).settings.enable_local_host);
        assert!(cx.global::<SharedAppStore>().settings.enable_local_host);
        assert!(
            view.read(cx)
                .notice
                .as_deref()
                .is_some_and(|note| note.contains("No local multibotd found")),
            "expected missing-daemon notice, got {:?}",
            view.read(cx).notice
        );
        assert!(
            MultibotSettings::load_from(&settings_path)
                .unwrap()
                .enable_local_host
        );
    })
    .unwrap();

    let (_rx, _shutdown) = cx.update(|cx| install_test_host(cx, "localhost"));
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("disconnect-local").is_some());
        assert!(window.try_find("connect-local").is_none());

        window.click("disconnect-local", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).settings.enable_local_host);
        {
            let store = cx.global::<SharedAppStore>();
            assert!(!store.settings.enable_local_host);
            assert!(store.host_connections["localhost"].manually_disconnected);
            assert!(!store.host_connections["localhost"].connected);
        }
        window.render_frame(cx);
        assert!(window.try_find("connect-local").is_some());
        assert!(window.try_find("disconnect-local").is_none());
        assert!(
            !MultibotSettings::load_from(&settings_path)
                .unwrap()
                .enable_local_host
        );
    })
    .unwrap();
}
