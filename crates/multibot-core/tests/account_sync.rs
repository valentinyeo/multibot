mod support;

use multibot_core::{
    MultibotSettings,
    account::load_sidebar_baseline,
    favicons::{favicon_sha256_hex, import_favicon_to_dir},
    settings::SshHostConfig,
    sync_store::{SyncedSidebarState, apply_sidebar_state, export_sidebar_state},
    workspaces::{
        SessionGroup, SessionMeta, SessionTitleOverride, StoredReaction, UnreadBoundary,
        WaitingEntry, Workspace, WorkspaceStore, atomic_write_json,
    },
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use support::{ICON, MockSync};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "multibot-sync-{}-{}-{}",
            std::process::id(),
            multibot_core::workspaces::now_unix_ms(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn host(name: &str) -> SshHostConfig {
    SshHostConfig {
        name: name.into(),
        hostname: format!("{name}.example.com"),
        user: "dev".into(),
        port: 2222,
        identity_file: Some("PRIVATE KEY secret-passphrase".into()),
    }
}

fn sidebar() -> WorkspaceStore {
    let mut store = WorkspaceStore::default();
    store.workspaces.push(Workspace {
        id: "project".into(),
        name: "Project".into(),
        ..Default::default()
    });
    store.groups.push(SessionGroup {
        id: "group".into(),
        name: "Active".into(),
        workspace_id: "project".into(),
        color: None,
        collapsed: true,
        position: 0,
    });
    store.session_meta.insert(
        "vps:claude:session".into(),
        SessionMeta {
            workspace_id: Some("project".into()),
            group_id: Some("group".into()),
            pinned: true,
            starred_pinned: true,
            ..Default::default()
        },
    );
    store.favorites.insert("vps:claude:session".into());
    store.pinned_section_collapsed = true;
    store.recents_section_collapsed = true;
    store.rooms_section_collapsed = true;
    store.unread_boundaries.insert(
        "vps:claude:session".into(),
        UnreadBoundary {
            last_read_assistant_id: Some("message-1".into()),
            last_read_ms: 90,
            manual_unread: Some(false),
        },
    );
    store.waiting_sessions.insert(
        "vps:claude:session".into(),
        WaitingEntry {
            archived_at_ms: 95,
            last_activity_ms: 90,
            last_assistant_id: Some("message-1".into()),
            was_unread: true,
            quiet_at_archive: true,
            approval_at_archive: true,
        },
    );
    store.inbox_excluded.insert("vps:claude:session".into());
    store
}

#[test]
fn two_devices_share_catalog_sidebar_and_verified_png_without_local_secrets() {
    let temp = Temp::new();
    let server = MockSync::new();
    let mut a = server.client(&temp.0.join("a-account.json"));
    let mut b = server.client(&temp.0.join("b-account.json"));
    let a_icons = temp.0.join("a-icons");
    let b_icons = temp.0.join("b-icons");
    let source = temp.0.join("source.png");
    fs::write(&source, ICON).unwrap();
    let filename = import_favicon_to_dir(&source, &a_icons).unwrap();
    let mut source = sidebar();
    source.workspaces[0].favicon = Some(filename.clone());
    source
        .session_meta
        .get_mut("vps:claude:session")
        .unwrap()
        .favicon = Some(filename.clone());
    source.session_titles.insert(
        "vps:claude:session".into(),
        SessionTitleOverride {
            title: "CHAT CONTENT transcript".into(),
            manual: true,
        },
    );
    source.reactions.insert(
        "vps:claude:session".into(),
        vec![StoredReaction {
            message_id: "CHAT CONTENT".into(),
            emoji: "ok".into(),
        }],
    );
    let mut expected = source.clone();
    expected.session_titles.clear();
    expected.reactions.clear();
    let key_file = temp.0.join("private-device-key");
    fs::write(
        &key_file,
        b"-----BEGIN PRIVATE KEY-----\nnever-upload-this-key\n",
    )
    .unwrap();
    let mut source_host = host("vps");
    source_host.identity_file = Some(key_file.to_string_lossy().into_owned());
    let exported =
        export_sidebar_state(&source, &[source_host], &a_icons, &Default::default(), 100);
    let payload = serde_json::to_string(&exported).unwrap();
    assert!(!payload.contains(key_file.to_str().unwrap()));
    assert!(!payload.contains("never-upload-this-key"));
    let a_state = a.sync_sidebar(&exported, &a_icons).unwrap();
    let b_state = b
        .sync_sidebar(&SyncedSidebarState::default(), &b_icons)
        .unwrap();
    assert_eq!(a_state, b_state);
    let mut restored = WorkspaceStore::default();
    let mut hosts = Vec::new();
    apply_sidebar_state(&b_state, &mut restored, &mut hosts).unwrap();
    assert_eq!(restored, expected);
    let mut public_host = host("vps");
    public_host.identity_file = None;
    assert_eq!(hosts, vec![public_host]);
    assert_eq!(fs::read(b_icons.join(&filename)).unwrap(), ICON);
    assert_eq!(b_state.favicon_hashes[&filename], favicon_sha256_hex(ICON));
    assert_eq!(server.blobs.lock().unwrap().len(), 1);
    let requests = server.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|(line, _)| line.starts_with("put /v1/multibot/favicons/"))
            .count(),
        1
    );
    assert!(
        requests
            .iter()
            .any(|(line, _)| line.starts_with("put /v1/multibot/sync "))
    );
}

#[test]
fn concurrent_offline_edits_and_deletes_survive_stale_device_puts_and_restart() {
    let temp = Temp::new();
    let server = MockSync::new();
    let mut a = server.client(&temp.0.join("a"));
    let mut b = server.client(&temp.0.join("b"));
    let icons = temp.0.join("icons");
    let base_store = sidebar();
    let base = export_sidebar_state(
        &base_store,
        &[host("vps")],
        &icons,
        &Default::default(),
        100,
    );
    a.sync_sidebar(&base, &icons).unwrap();
    let mut a_store = base_store.clone();
    let mut b_store = base_store;
    a_store.groups.clear();
    a_store.favorites.clear();
    a_store.pinned_section_collapsed = false;
    a_store.recents_section_collapsed = false;
    a_store.rooms_section_collapsed = false;
    a_store.waiting_sessions.clear();
    a_store.inbox_excluded.clear();
    b_store
        .unread_boundaries
        .get_mut("vps:claude:session")
        .unwrap()
        .last_read_assistant_id = Some("message-2".into());
    b_store
        .unread_boundaries
        .get_mut("vps:claude:session")
        .unwrap()
        .last_read_ms = 190;
    b_store.workspaces.push(Workspace {
        id: "offline-b".into(),
        name: "B's project".into(),
        ..Default::default()
    });
    b_store.session_meta.insert(
        "vps:codex:new".into(),
        SessionMeta {
            pinned: true,
            ..Default::default()
        },
    );
    let a_edit = export_sidebar_state(
        &a_store,
        &[host("vps"), host("a-server")],
        &icons,
        &base,
        200,
    );
    let b_edit = export_sidebar_state(
        &b_store,
        &[host("vps"), host("b-server")],
        &icons,
        &base,
        201,
    );
    let journal = temp.0.join("sidebar-sync.json");
    atomic_write_json(&journal, &a_edit).unwrap();
    let a_edit = load_sidebar_baseline(&journal).unwrap();
    a.sync_sidebar(&a_edit, &icons).unwrap();
    // A stale PUT must merge on the service too, even if both devices pulled before editing.
    b.push_sidebar(&b_edit).unwrap();
    let a_final = a.sync_sidebar(&a_edit, &icons).unwrap();
    let b_final = b.sync_sidebar(&b_edit, &icons).unwrap();
    assert_eq!(a_final, b_final);
    let mut restored = WorkspaceStore::default();
    let mut hosts = Vec::new();
    apply_sidebar_state(&b_final, &mut restored, &mut hosts).unwrap();
    assert_eq!(restored.workspaces.len(), 2);
    assert!(restored.groups.is_empty());
    assert!(restored.favorites.is_empty());
    assert!(restored.session_meta["vps:codex:new"].pinned);
    assert_eq!(hosts.len(), 3);
    assert!(b_final.groups["group"].deleted_at_ms.is_some());
    assert!(!restored.pinned_section_collapsed);
    assert!(!restored.recents_section_collapsed);
    assert!(!restored.rooms_section_collapsed);
    assert_eq!(
        restored.unread_boundaries["vps:claude:session"]
            .last_read_assistant_id
            .as_deref(),
        Some("message-2")
    );
    assert_eq!(
        restored.unread_boundaries["vps:claude:session"].last_read_ms,
        190
    );
    assert!(restored.waiting_sessions.is_empty());
    assert!(restored.inbox_excluded.is_empty());
    assert_eq!(
        b_final.waiting_sessions["vps:claude:session"].deleted_at_ms,
        Some(200)
    );
    assert_eq!(
        b_final.inbox_excluded["vps:claude:session"].deleted_at_ms,
        Some(200)
    );
    atomic_write_json(&journal, &a_final).unwrap();
    assert_eq!(load_sidebar_baseline(&journal).unwrap(), a_final);
    assert_eq!(a.sync_sidebar(&a_final, &icons).unwrap(), a_final);
}

#[test]
fn unavailable_endpoints_never_replace_local_state_or_persisted_data_and_recover() {
    let temp = Temp::new();
    let server = MockSync::new();
    let mut client = server.client(&temp.0.join("account"));
    let store = sidebar();
    let settings = MultibotSettings {
        ssh_hosts: vec![host("vps")],
        ..Default::default()
    };
    let icons = temp.0.join("icons");
    let state = export_sidebar_state(
        &store,
        &settings.ssh_hosts,
        &icons,
        &Default::default(),
        100,
    );
    let workspace_path = temp.0.join("workspaces.json");
    let settings_path = temp.0.join("settings.json");
    store.save_to(&workspace_path).unwrap();
    settings.save_to(&settings_path).unwrap();
    let before = (
        fs::read(&workspace_path).unwrap(),
        fs::read(&settings_path).unwrap(),
    );
    for status in [404, 503, 500] {
        server.status.store(status, Ordering::SeqCst);
        assert!(client.sync_sidebar(&state, &icons).is_err());
        assert_eq!(fs::read(&workspace_path).unwrap(), before.0);
        assert_eq!(fs::read(&settings_path).unwrap(), before.1);
        assert_eq!(WorkspaceStore::load_from(&workspace_path).unwrap(), store);
        assert_eq!(
            settings.ssh_hosts[0].identity_file.as_deref(),
            Some("PRIVATE KEY secret-passphrase")
        );
    }
    server.status.store(200, Ordering::SeqCst);
    assert_eq!(client.sync_sidebar(&state, &icons).unwrap(), state);
    // Closed listener is an actual connection failure, not an HTTP error.
    drop(server);
    assert!(client.sync_sidebar(&state, &icons).is_err());
    assert_eq!(fs::read(&workspace_path).unwrap(), before.0);
}

#[test]
fn older_account_server_still_accepts_moves_without_the_workspace_clock() {
    let temp = Temp::new();
    let server = MockSync::new();
    server.status.store(400, Ordering::SeqCst);
    let mut client = server.client(&temp.0.join("account"));
    let icons = temp.0.join("icons");
    let state = export_sidebar_state(&sidebar(), &[], &icons, &Default::default(), 100);
    let synced = client.sync_sidebar(&state, &icons).unwrap();
    assert_eq!(
        synced.session_meta["vps:claude:session"]
            .value
            .as_ref()
            .unwrap()
            .workspace_id
            .as_deref(),
        Some("project")
    );
    let stored = server.state.lock().unwrap();
    let meta = stored.session_meta["vps:claude:session"]
        .value
        .as_ref()
        .unwrap();
    assert_eq!(meta.workspace_id.as_deref(), Some("project"));
    assert_eq!(meta.workspace_updated_at_ms, None);
}

#[test]
fn corrupt_oversized_and_non_png_blobs_are_rejected_without_poisoning_cache() {
    let temp = Temp::new();
    let server = MockSync::new();
    let mut client = server.client(&temp.0.join("account"));
    let hash = favicon_sha256_hex(ICON);
    for bad in [b"not a PNG".to_vec(), vec![0; 64 * 1024 + 1]] {
        server.blobs.lock().unwrap().insert(hash.clone(), bad);
        assert!(client.fetch_favicon(&hash).is_err());
    }
    let text = b"PRIVATE KEY";
    assert!(
        client
            .push_favicon(&favicon_sha256_hex(text), text)
            .is_err()
    );
    assert!(client.fetch_favicon("../other-account").is_err());
    server
        .blobs
        .lock()
        .unwrap()
        .insert(hash.clone(), ICON.to_vec());
    assert_eq!(client.fetch_favicon(&hash).unwrap().unwrap(), ICON);
    let icons = temp.0.join("icons");
    fs::create_dir_all(&icons).unwrap();
    fs::write(icons.join("icon.png"), b"corrupt").unwrap();
    multibot_core::favicons::import_synced_favicon_to_dir("icon.png", &hash, ICON, &icons).unwrap();
    assert_eq!(fs::read(icons.join("icon.png")).unwrap(), ICON);
}

#[test]
fn malformed_remote_snapshot_and_corrupt_journal_are_not_empty_catalogs() {
    let temp = Temp::new();
    let server = MockSync::new();
    let mut client = server.client(&temp.0.join("account"));
    server.state.lock().unwrap().schema_version = 2;
    assert!(client.fetch_sidebar().is_err());
    let journal = temp.0.join("journal.json");
    assert_eq!(
        load_sidebar_baseline(&journal).unwrap(),
        SyncedSidebarState::default()
    );
    fs::write(&journal, b"broken local journal").unwrap();
    assert!(load_sidebar_baseline(&journal).is_err());
    assert_eq!(fs::read(&journal).unwrap(), b"broken local journal");
}
