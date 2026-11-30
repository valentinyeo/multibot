use super::*;

const ICON: &[u8] = include_bytes!("../test_fixtures/favicon-red.png");
const ICON_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";

#[gpui_kit::test]
fn repo_favicon_fetches_once_across_sessions_and_windows_then_updates_both(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (handle_a, view_a) = open_test_view_with_entity(cx);
    let (handle_b, view_b) = open_test_view_with_entity(cx);
    for (handle, view) in [(handle_a, &view_a), (handle_b, &view_b)] {
        cx.update_window(handle, |_, _, cx| {
            view.update(cx, |v, _| {
                v.sidebar_state.favicon_dir_override = Some(dir.path().into())
            });
        })
        .unwrap();
    }
    let rt = view_a.read_with(cx, |v, _| v.runtime.clone());
    let (mut requests, _shutdown) = cx.update(|cx| install_test_host(cx, "server"));
    let (_other_requests, _other_shutdown) = cx.update(|cx| install_test_host(cx, "other"));
    let hash = multibot_core::cache::sha256_hex(ICON);
    let mut session = make_session("first", AgentKind::Claude, "First", false);
    session.cwd = Some("/repo/first".into());
    session.repo_favicon_hash = Some(hash.clone());
    let mut second = session.clone();
    second.id = "second".into();
    second.cwd = Some("/repo/second".into());
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "server",
            1,
            UiBridgeEvent::Server(ServerEvent::Sessions {
                sessions: vec![session, second],
            }),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    let mut fetches = Vec::new();
    while let Ok(request) = requests.try_recv() {
        if let ClientRequest::GetRepoFavicon { cwd } = request {
            fetches.push(cwd);
        }
    }
    assert_eq!(fetches.len(), 1);
    let event = ServerEvent::RepoFavicon {
        cwd: fetches[0].clone(),
        hash: Some(hash.clone()),
        ext: Some("png".into()),
        data_base64: Some(ICON_BASE64.into()),
    };
    let filename = format!("repo-{hash}.png");
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "other",
            1,
            UiBridgeEvent::Server(event.clone()),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    assert!(!dir.path().join(&filename).exists());
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            "server",
            1,
            UiBridgeEvent::Server(event),
            &rt,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read(dir.path().join(&filename)).unwrap(), ICON);
    for view in [&view_a, &view_b] {
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.sidebar_state.favicon_paths.get(&filename),
                Some(&dir.path().join(&filename))
            );
        });
    }
    // A new window finds the PNG on disk without issuing another fetch.
    let (handle_c, view_c) = open_test_view_with_entity(cx);
    cx.update_window(handle_c, |_, _, cx| {
        view_c.update(cx, |v, cx| {
            v.sidebar_state.favicon_dir_override = Some(dir.path().into());
            v.refresh_favicon_paths(cx);
            assert!(v.sidebar_state.favicon_paths.contains_key(&filename));
        });
    })
    .unwrap();
    while let Ok(request) = requests.try_recv() {
        assert!(!matches!(request, ClientRequest::GetRepoFavicon { .. }));
    }
}

#[gpui_kit::test]
fn repo_favicon_respects_session_and_workspace_overrides(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (handle, view) = open_test_view_with_entity(cx);
    let (tx, mut requests) = mpsc::unbounded_channel();
    let hash = multibot_core::cache::sha256_hex(ICON);
    let filename = format!("repo-{hash}.png");
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.favicon_dir_override = Some(dir.path().into());
            v.connection.daemon_tx = Some(tx);
            let mut session = make_session("icons", AgentKind::Claude, "Icons", false);
            session.cwd = Some("/repo".into());
            session.repo_favicon_hash = Some(hash);
            let key = v.session_key_for(&session);
            v.connection.sessions = vec![session];
            let workspace = v.sidebar_state.workspace_store.create_workspace("Icons", None).unwrap();
            let store = &mut v.sidebar_state.workspace_store;
            store.assign_session_workspace(&key, &workspace.id);
            store.set_workspace_favicon(&workspace.id, Some("workspace.png".into()));
            store.set_session_favicon(&key, Some("session.png".into()));
            assert_eq!(store.resolve_session_favicon(&key), Some("session.png"));
            v.refresh_favicon_paths(cx);
            assert!(requests.try_recv().is_err());
            v.sidebar_state.workspace_store.set_session_favicon(&key, None);
            assert_eq!(v.sidebar_state.workspace_store.resolve_session_favicon(&key), Some("workspace.png"));
            v.refresh_favicon_paths(cx);
            assert!(requests.try_recv().is_err());
            v.sidebar_state.workspace_store.set_workspace_favicon(&workspace.id, None);
            v.refresh_favicon_paths(cx);
            assert!(matches!(requests.try_recv().unwrap(), ClientRequest::GetRepoFavicon { cwd } if cwd == "/repo"));
            v.refresh_favicon_paths(cx);
            assert!(requests.try_recv().is_err());
            std::fs::write(dir.path().join(&filename), ICON).unwrap();
            v.refresh_favicon_paths(cx);
            assert!(v.sidebar_state.favicon_paths.contains_key(&filename));
            assert!(requests.try_recv().is_err());
        });
    }).unwrap();
}
