use super::*;
use crate::settings::SettingsTab;
use multibot_proto::{ProviderQuotaSnapshot, QuotaWindow, QuotaWindowKind};

type Requests = mpsc::UnboundedReceiver<ClientRequest>;

fn connect_host(cx: &mut TestAppContext, label: &str, daemon_version: &str) -> Requests {
    cx.update(|cx| {
        let (requests, _shutdown) = install_test_host(cx, label);
        let store = cx.global_mut::<SharedAppStore>();
        let entry = store.host_connections.get_mut(label).unwrap();
        entry.daemon_version = Some(daemon_version.into());
        requests
    })
}

fn usage_requests(requests: &mut Requests) -> Vec<ClientRequest> {
    std::iter::from_fn(|| requests.try_recv().ok())
        .filter(|request| {
            matches!(
                request,
                ClientRequest::GetUsageLimits { .. }
                    | ClientRequest::SetAgentUsageLimitsVisible { .. }
            )
        })
        .collect()
}

fn codex_quota(account: &str, used: f32, updated_at_ms: u64) -> ProviderQuotaSnapshot {
    let resets_at_ms = Some(now_unix_ms() as u64 + 3_600_000);
    ProviderQuotaSnapshot {
        agent: AgentKind::Codex,
        pool_label: "Codex".into(),
        account_key: Some(account.into()),
        plan_label: Some("plus".into()),
        windows: vec![
            QuotaWindow::from_used("5-hour", QuotaWindowKind::FiveHour, used, resets_at_ms),
            QuotaWindow::from_used("Weekly", QuotaWindowKind::Weekly, 4.0, resets_at_ms),
        ],
        updated_at_ms,
        source: "test".into(),
        error: None,
    }
}

fn answer(
    cx: &mut TestAppContext,
    view: &Entity<MultibotView>,
    host: &str,
    snapshots: Vec<ProviderQuotaSnapshot>,
) {
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            host,
            1,
            UiBridgeEvent::Server(ServerEvent::UsageLimits {
                host_label: Some("machine-name".into()),
                snapshots,
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn usage_tab_pools_hosts_and_refreshes_on_click(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let current = multibot_proto::build_version();
    let mut contabo = connect_host(cx, "Contabo", current);
    let mut hetzner = connect_host(cx, "Hetzner", current);
    let mut outdated = connect_host(cx, "Outdated", "0.0.1");

    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-usage", cx);
        window.render_frame(cx);
        assert!(window.find("allow-agent-usage-limits").visible());
        assert!(window.try_find("usage-pool-0").is_none());
    })
    .unwrap();
    let asked = [ClientRequest::GetUsageLimits { refresh: false }];
    assert_eq!(usage_requests(&mut contabo), asked);
    assert_eq!(usage_requests(&mut hetzner), asked);
    assert!(usage_requests(&mut outdated).is_empty());

    answer(cx, &view, "Contabo", vec![codex_quota("a", 20.0, 10)]);
    answer(
        cx,
        &view,
        "Hetzner",
        vec![codex_quota("a", 60.0, 20), codex_quota("b", 1.0, 20)],
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("usage-bar-0-0").visible());
        assert!(window.find("usage-bar-0-1").visible());
        assert!(window.try_find("usage-pool-1").is_some());
        assert!(window.try_find("usage-pool-2").is_none());
        let pools = cx
            .global::<SharedAppStore>()
            .pooled_usage_limits(now_unix_ms() as u64);
        assert_eq!(pools[0].hosts, ["Contabo", "Hetzner"]);
        assert_eq!(pools[0].quota.windows[0].remaining_percent, 40.0);
        assert_eq!(pools[1].hosts, ["Hetzner"]);

        window.click("usage-refresh", cx);
        window.render_frame(cx);
    })
    .unwrap();
    let asked = [ClientRequest::GetUsageLimits { refresh: true }];
    assert_eq!(usage_requests(&mut contabo), asked);
    assert!(usage_requests(&mut outdated).is_empty());

    // A host that is gone takes its numbers with it.
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.host_connections.get_mut("Hetzner").unwrap().connected = false;
        let pools = store.pooled_usage_limits(now_unix_ms() as u64);
        assert_eq!(pools.len(), 1);
        assert_eq!(pools[0].hosts, ["Contabo"]);
    });
}

#[gpui_kit::test]
fn ctrl_k_and_the_slash_command_open_the_usage_tab(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut requests = connect_host(cx, "Contabo", multibot_proto::build_version());
    let assert_open = |requests: &mut Requests, cx: &mut TestAppContext| {
        view.update(cx, |v, _| {
            assert_eq!(v.main_surface, MainSurface::Settings);
            assert_eq!(v.settings_tab, SettingsTab::Usage);
            v.set_main_surface(MainSurface::Chat);
            v.settings_tab = SettingsTab::General;
        });
        assert_eq!(
            usage_requests(requests),
            [ClientRequest::GetUsageLimits { refresh: false }]
        );
    };

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Usage limits", cx);
        window.render_frame(cx);
        window.click("pal-cmd-usage-limits", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_open(&mut requests, cx);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            let session = make_session("s1", AgentKind::Claude, "One", false);
            v.selection.selected_session = Some(session);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("/usage-limits ", window, cx);
            });
            v.send_current_prompt(window, cx);
            assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), "");
        });
    })
    .unwrap();
    while let Ok(request) = requests.try_recv() {
        assert!(!matches!(request, ClientRequest::SendPrompt { .. }));
        if request == (ClientRequest::GetUsageLimits { refresh: false }) {
            view.read_with(cx, |v, _| {
                assert_eq!(v.main_surface, MainSurface::Settings);
                assert_eq!(v.settings_tab, SettingsTab::Usage);
            });
            return;
        }
    }
    panic!("/usage-limits asked no host for its limits");
}

#[gpui_kit::test]
fn agent_visibility_is_saved_and_reaches_hosts_now_and_on_connect(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_test_view_with_entity(cx);
    let current = multibot_proto::build_version();
    let mut requests = connect_host(cx, "Contabo", current);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(path.clone());
            v.open_usage_limits(cx);
        });
        window.render_frame(cx);
        window.click("allow-agent-usage-limits", cx);
        window.render_frame(cx);
    })
    .unwrap();
    let enabled = ClientRequest::SetAgentUsageLimitsVisible { enabled: true };
    assert!(usage_requests(&mut requests).contains(&enabled));
    let saved = MultibotSettings::load_from(&path).unwrap();
    assert!(saved.allow_agent_usage_limits);

    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    for (version, expected) in [("0.0.1", false), (current, true)] {
        cx.update(|cx| {
            MultibotView::apply_host_bridge_event_to_app(
                "Contabo",
                1,
                UiBridgeEvent::Server(ServerEvent::HelloAck {
                    protocol_version: 1,
                    hostname: "contabo".into(),
                    daemon_version: version.into(),
                    binary_hash: "deadbeef1234".into(),
                    pid: 99,
                }),
                &rt,
                cx,
            );
        });
        cx.run_until_parked();
        // The open tab also asks the host that just came back.
        let sent = usage_requests(&mut requests);
        for request in [&enabled, &ClientRequest::GetUsageLimits { refresh: false }] {
            assert_eq!(sent.contains(request), expected, "{version}: {sent:?}");
        }
    }
}
