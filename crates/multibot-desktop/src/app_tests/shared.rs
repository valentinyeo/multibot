use super::*;

#[gpui_kit::test]
fn shared_sync_back_pulls_missed_domains_immediately(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            for writer in 0..4 {
                let store = cx.global_mut::<SharedAppStore>();
                let notice = format!("missed notice {writer}");
                store.daemon_notice = Some(notice.clone());
                store.daemon_notice_seq += 1;
                store.settings.last_update_etag = Some(format!("etag-{writer}"));
                let workspace = store
                    .workspace_store
                    .create_workspace(&notice, None)
                    .unwrap();
                store.bump_revision();
                match writer {
                    0 => {
                        v.settings.chat_font_size_pt = 18;
                        v.sync_settings_to_shared(cx);
                    }
                    1 => v.sync_sessions_to_shared(cx),
                    2 => {
                        // This writer owns the workspace slice; other domains must still pull.
                        v.sync_workspace_to_shared(cx);
                    }
                    _ => v.sync_update_state_to_shared(cx),
                }
                assert_eq!(v.notice.as_deref(), Some(notice.as_str()));
                assert_eq!(v.settings.last_update_etag, Some(format!("etag-{writer}")));
                if writer != 2 {
                    assert!(
                        v.sidebar_state
                            .workspace_store
                            .workspaces
                            .iter()
                            .any(|w| w.id == workspace.id)
                    );
                }
                assert_eq!(
                    v.sync.last_synced_revision,
                    cx.global::<SharedAppStore>().revision
                );
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn shared_update_ui_dismissal_preserves_sibling_settings(cx: &mut TestAppContext) {
    let (handle_a, view_a) = open_test_view_with_entity(cx);
    let (handle_b, view_b) = open_test_view_with_entity(cx);
    cx.update_window(handle_a, |_, _, cx| {
        view_a.update(cx, |v, cx| {
            let release = ReleaseInfo {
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
            };
            v.update_ui
                .set_update_state(UpdateState::Available(release));
            let store = cx.global_mut::<SharedAppStore>();
            store.settings.chat_font_size_pt = 19;
            store.settings.last_update_etag = Some("background-etag".into());
            let before = store.bump_revision();
            v.dismiss_current_update(cx);
            let store = cx.global::<SharedAppStore>();
            assert!(store.revision > before);
            assert_eq!(store.settings.chat_font_size_pt, 19);
            assert_eq!(
                store.settings.last_update_etag.as_deref(),
                Some("background-etag")
            );
            assert_eq!(
                v.settings.dismissed_update_version.as_deref(),
                Some("9.9.9")
            );
        });
    })
    .unwrap();
    cx.update_window(handle_b, |_, _, cx| {
        view_b.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert_eq!(
                v.settings.dismissed_update_version.as_deref(),
                Some("9.9.9")
            );
            assert_eq!(v.settings.chat_font_size_pt, 19);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn shared_browser_pane_split_sync_respects_active_drag(cx: &mut TestAppContext) {
    let (handle_a, view_a) = open_test_view_with_entity(cx);
    let (handle_b, view_b) = open_test_view_with_entity(cx);
    cx.update_window(handle_a, |_, _, cx| {
        view_a.update(cx, |v, cx| {
            v.browser.model.split_ratio = 0.7;
            v.persist_browser_split(cx);
        });
    })
    .unwrap();
    cx.update_window(handle_b, |_, _, cx| {
        view_b.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert_eq!(v.browser.model.split_ratio, 0.7);
            v.browser.browser_split_dragging = true;
            v.browser.model.split_ratio = 0.6;
            let store = cx.global_mut::<SharedAppStore>();
            store.settings.browser_split_ratio = Some(0.8);
            store.bump_revision();
            v.sync_from_shared_store(cx);
            assert_eq!(v.settings.browser_split_ratio, Some(0.8));
            assert_eq!(v.browser.model.split_ratio, 0.6);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn shared_computer_view_split_sync_respects_active_drag(cx: &mut TestAppContext) {
    let (handle_a, view_a) = open_test_view_with_entity(cx);
    let (handle_b, view_b) = open_test_view_with_entity(cx);
    cx.update_window(handle_a, |_, _, cx| {
        view_a.update(cx, |v, cx| {
            v.computer_split.ratio = 0.7;
            v.persist_computer_split(cx);
        });
    })
    .unwrap();
    cx.update_window(handle_b, |_, _, cx| {
        view_b.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            assert_eq!(v.computer_split.ratio, 0.7);
            v.computer_split.dragging = true;
            v.computer_split.ratio = 0.6;
            let store = cx.global_mut::<SharedAppStore>();
            store.settings.computer_split_ratio = Some(0.8);
            store.bump_revision();
            v.sync_from_shared_store(cx);
            assert_eq!(v.settings.computer_split_ratio, Some(0.8));
            assert_eq!(v.computer_split.ratio, 0.6);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn shared_multi_host_reconnect_clears_only_reconnected_host_requests(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let (_rx_a, _shutdown_a) = cx.update(|cx| install_test_host(cx, "host-a"));
    let (_rx_b, _shutdown_b) = cx.update(|cx| install_test_host(cx, "host-b"));
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            for host in ["host-a", "host-b"] {
                let key = format!("session-{host}");
                v.history.pending_switch_tokens.insert(
                    key.clone(),
                    SwitchToken {
                        generation: 1,
                        key: CacheKey::new(host, AgentKind::Claude, format!("session-{host}")),
                    },
                );
                v.history.pending_older_page_before.insert(key, 100);
            }
            v.selection.selected_session_host = Some("host-b".into());
            v.selection.pending_spawn_open = true;
            v.chat_state.pending_harness_switch = Some("codex".into());
            v.sync_from_shared_store(cx);
            assert_eq!(
                v.history.pending_switch_tokens.len(),
                2,
                "first connect must not reset requests"
            );
            assert!(v.selection.pending_spawn_open);
            let store = cx.global_mut::<SharedAppStore>();
            store
                .host_connections
                .get_mut("host-a")
                .unwrap()
                .connection_gen = 2;
            store.connection_gen += 1;
            store.bump_revision();
            v.sync_from_shared_store(cx);
            let key_a = "session-host-a".to_string();
            let key_b = "session-host-b".to_string();
            assert!(!v.history.pending_switch_tokens.contains_key(&key_a));
            assert!(!v.history.pending_older_page_before.contains_key(&key_a));
            assert!(v.history.pending_switch_tokens.contains_key(&key_b));
            assert!(v.history.pending_older_page_before.contains_key(&key_b));
            assert!(v.selection.pending_spawn_open);
            assert!(v.chat_state.pending_harness_switch.is_some());
            v.selection.selected_session_host = Some("host-a".into());
            let store = cx.global_mut::<SharedAppStore>();
            store
                .host_connections
                .get_mut("host-a")
                .unwrap()
                .connection_gen = 3;
            store.bump_revision();
            v.sync_from_shared_store(cx);
            assert!(!v.selection.pending_spawn_open);
            assert!(v.chat_state.pending_harness_switch.is_none());
            assert_eq!(
                v.sync.last_synced_connection_gen,
                cx.global::<SharedAppStore>().connection_gen
            );
            let store = cx.global_mut::<SharedAppStore>();
            store.host_connections.remove("host-a");
            store.bump_revision();
            v.sync_from_shared_store(cx);
            assert!(!v.sync.last_synced_host_gens.contains_key("host-a"));
        });
    })
    .unwrap();
}
