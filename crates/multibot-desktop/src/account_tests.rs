use super::*;
use gpui_kit::AppContext;
use multibot_core::{
    MultibotSettings,
    settings::SshHostConfig,
    workspaces::{
        DEFAULT_WORKSPACE_ID, SessionGroup, SessionMeta, SessionTitleOverride, UnreadBoundary,
        WaitingEntry, Workspace,
    },
};

#[path = "../../multibot-core/tests/support/mod.rs"]
mod support;
use support::{ICON, MockSync};

fn device() -> (SharedAppStore, watch::Receiver<SyncedSidebarState>) {
    let mut store = SharedAppStore::new(MultibotSettings::default());
    let initial = export_sidebar_metadata(&store.workspace_store, &[], &Default::default(), 100);
    let (tx, rx) = watch::channel(initial.clone());
    store.account.sync_state = Some(initial);
    store.account.sync_tx = Some(tx);
    (store, rx)
}

#[test]
fn desktop_devices_sync_the_same_sidebar_and_icon_using_background_round() {
    let temp = tempfile::tempdir().unwrap();
    let server = MockSync::new();
    let (mut a, mut a_changes) = device();
    let (mut b, _) = device();
    let icons_a = temp.path().join("a-icons");
    let icons_b = temp.path().join("b-icons");
    let source = temp.path().join("icon.png");
    std::fs::write(&source, ICON).unwrap();
    let filename = multibot_core::favicons::import_favicon_to_dir(&source, &icons_a).unwrap();
    a.settings.ssh_hosts.push(SshHostConfig {
        name: "vps".into(),
        hostname: "vps.example.com".into(),
        user: "dev".into(),
        port: 22,
        identity_file: Some("PRIVATE KEY secret-passphrase".into()),
    });
    a.workspace_store.workspaces.push(Workspace {
        id: "synced".into(),
        name: "Synced".into(),
        favicon: Some(filename.clone()),
        ..Default::default()
    });
    a.workspace_store.groups.push(SessionGroup {
        id: "g".into(),
        name: "Group".into(),
        color: None,
        collapsed: true,
        workspace_id: "synced".into(),
        position: 1,
    });
    a.workspace_store.session_meta.insert(
        "vps:claude:a".into(),
        SessionMeta {
            workspace_id: Some("synced".into()),
            group_id: Some("g".into()),
            pinned: true,
            ..Default::default()
        },
    );
    a.workspace_store.favorites.insert("vps:claude:a".into());
    a.workspace_store.session_titles.insert(
        "vps:claude:a".into(),
        SessionTitleOverride {
            title: "CHAT CONTENT transcript".into(),
            manual: true,
        },
    );
    a.bump_revision();
    assert!(a_changes.has_changed().unwrap());
    let pending = a_changes.borrow_and_update().clone();
    let mut client = server.client(&temp.path().join("a-account"));
    let remote = sync_round(
        &mut client,
        pending,
        &icons_a,
        &temp.path().join("a-journal"),
    )
    .unwrap();
    apply_sync_result(&mut a, &remote).unwrap();
    let mut client = server.client(&temp.path().join("b-account"));
    let remote = sync_round(
        &mut client,
        b.account.sync_state.clone().unwrap(),
        &icons_b,
        &temp.path().join("b-journal"),
    )
    .unwrap();
    assert!(apply_sync_result(&mut b, &remote).unwrap());
    assert_eq!(b.workspace_store.workspaces, a.workspace_store.workspaces);
    assert_eq!(b.workspace_store.groups, a.workspace_store.groups);
    assert_eq!(
        b.workspace_store.session_meta,
        a.workspace_store.session_meta
    );
    assert_eq!(b.workspace_store.favorites, a.workspace_store.favorites);
    assert!(b.workspace_store.session_titles.is_empty());
    assert!(b.settings.ssh_hosts[0].identity_file.is_none());
    assert_eq!(std::fs::read(icons_b.join(filename)).unwrap(), ICON);
    assert_eq!(server.blobs.lock().unwrap().len(), 1);
    assert_eq!(server.state.lock().unwrap().hosts.len(), 1);
    assert!(!server.requests.lock().unwrap().is_empty());
    assert_eq!(server.status.load(std::sync::atomic::Ordering::SeqCst), 200);
    // Acknowledged, unchanged revisions (including new chat messages) do not queue sync.
    a_changes.borrow_and_update();
    a.bump_revision();
    assert!(!a_changes.has_changed().unwrap());
}

#[test]
fn desktop_rebases_inflight_edits_and_keeps_authentication_local() {
    let temp = tempfile::tempdir().unwrap();
    let server = MockSync::new();
    let (mut a, _) = device();
    let (mut b, _) = device();
    let icons = temp.path().join("icons");
    let mut client_a = server.client(&temp.path().join("a"));
    let mut client_b = server.client(&temp.path().join("b"));
    a.settings.ssh_hosts.push(SshHostConfig {
        name: "vps".into(),
        hostname: "vps.example.com".into(),
        user: "dev".into(),
        port: 22,
        identity_file: Some("PRIVATE KEY".into()),
    });
    a.bump_revision();
    let response = sync_round(
        &mut client_a,
        a.account.sync_state.clone().unwrap(),
        &icons,
        &temp.path().join("a-journal"),
    )
    .unwrap();
    // Edit A after its HTTP snapshot was taken but before the response is applied.
    a.workspace_store.pinned_section_collapsed = true;
    a.workspace_store.recents_section_collapsed = true;
    a.workspace_store.rooms_section_collapsed = true;
    a.workspace_store.unread_boundaries.insert(
        "vps:claude:a".into(),
        UnreadBoundary {
            last_read_ms: 150,
            manual_unread: Some(true),
            ..Default::default()
        },
    );
    b.workspace_store.waiting_sessions.insert(
        "vps:claude:b".into(),
        WaitingEntry {
            archived_at_ms: 160,
            ..Default::default()
        },
    );
    b.workspace_store
        .inbox_excluded
        .insert("vps:claude:c".into());
    a.workspace_store.workspaces.push(Workspace {
        id: "a-offline".into(),
        name: "A".into(),
        ..Default::default()
    });
    a.bump_revision();
    b.workspace_store.workspaces.push(Workspace {
        id: "b-offline".into(),
        name: "B".into(),
        ..Default::default()
    });
    b.bump_revision();
    let b_response = sync_round(
        &mut client_b,
        b.account.sync_state.clone().unwrap(),
        &icons,
        &temp.path().join("b-journal"),
    )
    .unwrap();
    apply_sync_result(&mut a, &response).unwrap();
    assert!(
        a.workspace_store
            .workspaces
            .iter()
            .any(|w| w.id == "a-offline")
    );
    apply_sync_result(&mut b, &b_response).unwrap();
    let response = sync_round(
        &mut client_a,
        a.account.sync_state.clone().unwrap(),
        &icons,
        &temp.path().join("a-journal"),
    )
    .unwrap();
    apply_sync_result(&mut a, &response).unwrap();
    let response = sync_round(
        &mut client_b,
        b.account.sync_state.clone().unwrap(),
        &icons,
        &temp.path().join("b-journal"),
    )
    .unwrap();
    apply_sync_result(&mut b, &response).unwrap();
    assert_eq!(a.workspace_store, b.workspace_store);
    assert!(b.workspace_store.pinned_section_collapsed);
    assert!(b.workspace_store.recents_section_collapsed);
    assert!(b.workspace_store.rooms_section_collapsed);
    assert_eq!(
        b.workspace_store.unread_boundaries["vps:claude:a"].manual_unread,
        Some(true)
    );
    assert_eq!(
        a.workspace_store.waiting_sessions["vps:claude:b"].archived_at_ms,
        160
    );
    assert!(a.workspace_store.inbox_excluded.contains("vps:claude:c"));
    assert!(
        a.workspace_store
            .workspaces
            .iter()
            .any(|w| w.id == "a-offline")
    );
    assert!(
        a.workspace_store
            .workspaces
            .iter()
            .any(|w| w.id == "b-offline")
    );
    assert_eq!(
        a.settings.ssh_hosts[0].identity_file.as_deref(),
        Some("PRIVATE KEY")
    );
    assert!(b.settings.ssh_hosts[0].identity_file.is_none());
}

#[gpui_kit::test]
fn account_inbox_and_section_changes_reach_every_open_window(cx: &mut gpui_kit::TestAppContext) {
    let (handle_a, view_a) = crate::app::tests::open_test_view_with_entity(cx);
    let (handle_b, view_b) = crate::app::tests::open_test_view_with_entity(cx);
    let mut source = cx.update(|cx| cx.global::<SharedAppStore>().workspace_store.clone());
    let mut baseline = export_sidebar_metadata(&source, &[], &Default::default(), 100);
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.account.sync_state = Some(baseline.clone());
    });
    for collapsed in [true, false] {
        source.pinned_section_collapsed = collapsed;
        source.recents_section_collapsed = collapsed;
        source.rooms_section_collapsed = collapsed;
        if collapsed {
            source.unread_boundaries.insert(
                "vps:claude:a".into(),
                UnreadBoundary {
                    last_read_assistant_id: Some("message-1".into()),
                    last_read_ms: 150,
                    manual_unread: Some(false),
                },
            );
            source.waiting_sessions.insert(
                "vps:claude:b".into(),
                WaitingEntry {
                    archived_at_ms: 160,
                    last_assistant_id: Some("message-2".into()),
                    quiet_at_archive: true,
                    approval_at_archive: true,
                    ..Default::default()
                },
            );
            source.inbox_excluded.insert("vps:claude:c".into());
        } else {
            source.unread_boundaries.clear();
            source.waiting_sessions.clear();
            source.inbox_excluded.clear();
        }
        let remote =
            export_sidebar_metadata(&source, &[], &baseline, if collapsed { 200 } else { 300 });
        cx.update(|cx| {
            let store = cx.global_mut::<SharedAppStore>();
            assert!(apply_sync_result(store, &remote).unwrap());
            store.bump_revision();
            assert_eq!(store.workspace_store, source);
        });
        cx.run_until_parked();
        for (handle, view) in [(handle_a, &view_a), (handle_b, &view_b)] {
            cx.update_window(handle, |_, _, cx| {
                let sidebar = &view.read(cx).sidebar_state;
                assert_eq!(sidebar.workspace_store, source);
                assert_eq!(sidebar.recents_collapsed, collapsed);
            })
            .unwrap();
        }
        baseline = remote;
    }
}

#[test]
fn desktop_outage_keeps_sidebar_usable_and_journals_offline_tombstones() {
    let temp = tempfile::tempdir().unwrap();
    let server = MockSync::new();
    let (mut store, _) = device();
    let journal = temp.path().join("journal");
    let icons = temp.path().join("icons");
    let mut client = server.client(&temp.path().join("account"));
    store.workspace_store.workspaces.push(Workspace {
        id: "delete-me".into(),
        name: "Delete me".into(),
        ..Default::default()
    });
    store.bump_revision();
    let remote = sync_round(
        &mut client,
        store.account.sync_state.clone().unwrap(),
        &icons,
        &journal,
    )
    .unwrap();
    apply_sync_result(&mut store, &remote).unwrap();
    store
        .workspace_store
        .workspaces
        .retain(|w| w.id != "delete-me");
    store.bump_revision();
    let before = store.workspace_store.clone();
    for status in [404, 503] {
        server
            .status
            .store(status, std::sync::atomic::Ordering::SeqCst);
        assert!(
            sync_round(
                &mut client,
                store.account.sync_state.clone().unwrap(),
                &icons,
                &journal
            )
            .is_err()
        );
        assert_eq!(store.workspace_store, before);
        let journal = load_sidebar_baseline(&journal).unwrap();
        assert!(journal.workspaces["delete-me"].deleted_at_ms.is_some());
    }
    server
        .status
        .store(200, std::sync::atomic::Ordering::SeqCst);
    let remote = sync_round(
        &mut client,
        store.account.sync_state.clone().unwrap(),
        &icons,
        &journal,
    )
    .unwrap();
    apply_sync_result(&mut store, &remote).unwrap();
    assert_eq!(store.workspace_store, before);
    drop(server);
    assert!(
        sync_round(
            &mut client,
            store.account.sync_state.clone().unwrap(),
            &icons,
            &journal
        )
        .is_err()
    );
    assert_eq!(store.workspace_store, before);
}

#[test]
fn desktop_sync_reconciles_duplicate_ids_and_propagates_tombstones_across_devices() {
    let (mut a, _) = device();
    let (mut b, _) = device();

    // Device A uses the current workspace IDs.
    a.workspace_store.workspaces = vec![
        Workspace {
            id: "Vstack".into(),
            name: "Vstack".into(),
            ..Default::default()
        },
        Workspace {
            id: "ws-460962812-0".into(),
            name: "Hypertask".into(),
            ..Default::default()
        },
    ];
    for key in ["vps:claude:a-one", "vps:claude:a-two"] {
        a.workspace_store.session_meta.insert(
            key.into(),
            SessionMeta {
                workspace_id: Some("Vstack".into()),
                ..Default::default()
            },
        );
    }
    for key in ["vps:claude:a-ht-one", "vps:claude:a-ht-two"] {
        a.workspace_store.session_meta.insert(
            key.into(),
            SessionMeta {
                workspace_id: Some("ws-460962812-0".into()),
                ..Default::default()
            },
        );
    }
    let a_state = export_sidebar_metadata(&a.workspace_store, &[], &Default::default(), 1000);
    a.account.sync_state = Some(a_state);

    // Device B still uses its older December IDs for the same two workspace names.
    b.workspace_store.workspaces = vec![
        Workspace {
            id: "ws-old-vstack".into(),
            name: "Vstack".into(),
            ..Default::default()
        },
        Workspace {
            id: "hypertask".into(),
            name: "Hypertask".into(),
            ..Default::default()
        },
    ];
    b.workspace_store.session_meta.insert(
        "vps:claude:b-vstack".into(),
        SessionMeta {
            workspace_id: Some("ws-old-vstack".into()),
            ..Default::default()
        },
    );
    let b_state = export_sidebar_metadata(&b.workspace_store, &[], &Default::default(), 2000);
    b.account.sync_state = Some(b_state.clone());

    // Round 1 on Device A: both same-name pairs collapse onto one survivor each.
    assert!(apply_sync_result(&mut a, &b_state).unwrap());
    let a_next = a.account.sync_state.clone().unwrap();
    assert!(a.workspace_store.workspace_by_id("ws-old-vstack").is_none());
    assert!(a.workspace_store.workspace_by_id("hypertask").is_none());
    assert_eq!(
        a.workspace_store.workspace_by_id("Vstack").unwrap().name,
        "Vstack"
    );
    assert_eq!(
        a.workspace_store
            .workspace_by_id("ws-460962812-0")
            .unwrap()
            .name,
        "Hypertask"
    );
    assert_eq!(
        a.workspace_store.session_meta["vps:claude:b-vstack"]
            .workspace_id
            .as_deref(),
        Some("Vstack")
    );
    assert!(a_next.workspaces["ws-old-vstack"].deleted_at_ms.is_some());
    assert!(a_next.workspaces["hypertask"].deleted_at_ms.is_some());
    assert!(a_next.workspaces["ws-460962812-0"].deleted_at_ms.is_none());
    // The loser tombstone is at least as new as the survivor's clock, the exact production
    // shape that used to delete the survivor on the next sync round.
    assert!(
        a_next.workspaces["hypertask"].deleted_at_ms.unwrap()
            >= a_next.workspaces["ws-460962812-0"].updated_at_ms
    );

    // Round 1 on Device B: the loser tombstones land there too.
    assert!(apply_sync_result(&mut b, &a_next).unwrap());
    let b_next = b.account.sync_state.clone().unwrap();
    assert!(b.workspace_store.workspace_by_id("ws-old-vstack").is_none());
    assert!(b.workspace_store.workspace_by_id("hypertask").is_none());
    assert!(b.workspace_store.workspace_by_id("ws-460962812-0").is_some());
    assert_eq!(
        b.workspace_store.session_meta["vps:claude:b-vstack"]
            .workspace_id
            .as_deref(),
        Some("Vstack")
    );

    // Round 2 on both devices: the dedup tombstone named "hypertask" must never delete
    // the surviving "ws-460962812-0" that happens to carry the same workspace name.
    apply_sync_result(&mut a, &b_next).unwrap();
    let a_round2 = a.account.sync_state.clone().unwrap();
    let survivor = a
        .workspace_store
        .workspace_by_id("ws-460962812-0")
        .expect("Hypertask survivor must survive the dedup tombstone");
    assert_eq!(survivor.name, "Hypertask");
    let kept_on_a = a
        .workspace_store
        .session_meta
        .values()
        .filter(|meta| meta.workspace_id.as_deref() == Some("ws-460962812-0"))
        .count();
    assert_eq!(kept_on_a, 2);
    assert!(a_round2.workspaces["hypertask"].deleted_at_ms.is_some());
    assert!(a_round2.workspaces["ws-460962812-0"].deleted_at_ms.is_none());

    apply_sync_result(&mut b, &a_round2).unwrap();
    assert_eq!(
        b.workspace_store
            .workspace_by_id("ws-460962812-0")
            .map(|workspace| workspace.name.as_str()),
        Some("Hypertask")
    );
    let kept_on_b = b
        .workspace_store
        .session_meta
        .values()
        .filter(|meta| meta.workspace_id.as_deref() == Some("ws-460962812-0"))
        .count();
    assert_eq!(kept_on_b, 2);

    // An exact-ID deletion still propagates cleanly now that the duplicates are gone.
    a.workspace_store
        .delete_workspace("ws-460962812-0", Some(DEFAULT_WORKSPACE_ID))
        .unwrap();
    a.queue_sidebar_sync();
    let a_deleted = a.account.sync_state.clone().unwrap();
    assert!(a_deleted.workspaces["ws-460962812-0"].deleted_at_ms.is_some());
    assert!(a.workspace_store.workspace_by_id("ws-460962812-0").is_none());

    assert!(apply_sync_result(&mut b, &a_deleted).unwrap());
    assert!(b.workspace_store.workspace_by_id("ws-460962812-0").is_none());
    assert!(b
        .workspace_store
        .workspace_by_id(DEFAULT_WORKSPACE_ID)
        .is_some());
    assert_eq!(
        b.workspace_store.session_meta["vps:claude:a-ht-one"]
            .workspace_id
            .as_deref(),
        Some(DEFAULT_WORKSPACE_ID)
    );
    assert_eq!(
        b.workspace_store.session_meta["vps:claude:a-ht-two"]
            .workspace_id
            .as_deref(),
        Some(DEFAULT_WORKSPACE_ID)
    );
}

#[test]
fn desktop_sync_reconciles_duplicate_host_endpoints_and_propagates_tombstones() {
    let (mut a, _) = device();
    let (mut b, _) = device();

    // Device A is on the newer December label.
    a.settings.ssh_hosts = vec![SshHostConfig {
        name: "VPS Contabo".into(),
        hostname: "80.190.82.74".into(),
        user: "valentin".into(),
        port: 22,
        identity_file: None,
    }];
    let a_state =
        export_sidebar_metadata(&a.workspace_store, &a.settings.ssh_hosts, &Default::default(), 2000);
    a.account.sync_state = Some(a_state);

    // Device B still carries the legacy label for the same endpoint.
    b.settings.ssh_hosts = vec![SshHostConfig {
        name: "Server 1".into(),
        hostname: "80.190.82.74".into(),
        user: "valentin".into(),
        port: 22,
        identity_file: None,
    }];
    let b_state =
        export_sidebar_metadata(&b.workspace_store, &b.settings.ssh_hosts, &Default::default(), 1000);
    b.account.sync_state = Some(b_state.clone());

    assert!(apply_sync_result(&mut a, &b_state).unwrap());
    let a_names: Vec<&str> = a
        .settings
        .ssh_hosts
        .iter()
        .map(|host| host.name.as_str())
        .collect();
    assert_eq!(a_names, vec!["VPS Contabo"]);
    let a_next = a.account.sync_state.clone().unwrap();
    assert!(a_next.hosts["Server 1"].deleted_at_ms.is_some());
    assert!(a_next.hosts["VPS Contabo"].deleted_at_ms.is_none());

    // The tombstoned legacy label does not come back on the other device.
    assert!(apply_sync_result(&mut b, &a_next).unwrap());
    let b_names: Vec<&str> = b
        .settings
        .ssh_hosts
        .iter()
        .map(|host| host.name.as_str())
        .collect();
    assert_eq!(b_names, vec!["VPS Contabo"]);
}

#[test]
fn missing_sync_journal_never_overwrites_a_newer_remote_workspace_move() {
    const CHAT: &str = "vps contabo:antigravity:5f521dc6";
    const LOCAL_ONLY: &str = "vps contabo:antigravity:9063b0b0";
    let hypertask = Workspace {
        id: "ws-hypertask-1".into(),
        name: "Hypertask".into(),
        ..Default::default()
    };
    let (mut remote_device, _) = device();
    remote_device.workspace_store.workspaces.push(hypertask);
    remote_device
        .workspace_store
        .assign_session_workspace(CHAT, "ws-hypertask-1");
    let remote = export_sidebar_metadata(
        &remote_device.workspace_store,
        &[],
        &Default::default(),
        1_700_000_000_000,
    );

    let (mut fresh, _) = device();
    fresh
        .workspace_store
        .assign_session_workspace(CHAT, DEFAULT_WORKSPACE_ID);
    fresh
        .workspace_store
        .assign_session_workspace(LOCAL_ONLY, DEFAULT_WORKSPACE_ID);
    let temp = tempfile::tempdir().unwrap();
    let baseline = load_sidebar_baseline(&temp.path().join("sidebar-sync.json")).unwrap();
    let initial = initial_sync_state(&fresh, &baseline);
    assert_eq!(initial.session_meta[CHAT].updated_at_ms, 1);
    fresh.account.sync_state = Some(initial.clone());

    assert!(apply_sync_result(&mut fresh, &remote).unwrap());
    assert_eq!(
        fresh.workspace_store.session_meta[CHAT]
            .workspace_id
            .as_deref(),
        Some("ws-hypertask-1")
    );
    let uploaded = merge_sidebar_state(&remote, &initial);
    assert_eq!(uploaded.session_meta[CHAT], remote.session_meta[CHAT]);
    assert!(uploaded.session_meta.contains_key(LOCAL_ONLY));

    // With a journal, a local edit made while the app was closed still gets a current clock.
    fresh
        .workspace_store
        .assign_session_workspace(CHAT, DEFAULT_WORKSPACE_ID);
    let journal = fresh.account.sync_state.clone().unwrap();
    let restarted = initial_sync_state(&fresh, &journal);
    assert!(restarted.session_meta[CHAT].updated_at_ms > 1_700_000_000_000);
}
