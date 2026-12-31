use super::*;
use crate::favicons::favicon_sha256_hex;
use crate::settings::MultibotSettings;
use crate::workspaces::{SessionTitleOverride, StoredReaction, WorkspaceFolder};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "multibot-sync-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn workspace(id: &str, position: usize) -> Workspace {
    Workspace {
        id: id.into(),
        name: format!("Workspace {id}"),
        position,
        ..Default::default()
    }
}

fn group(id: &str) -> SessionGroup {
    SessionGroup {
        id: id.into(),
        name: format!("Group {id}"),
        color: Some("#112233".into()),
        collapsed: true,
        workspace_id: "a".into(),
        position: 0,
    }
}

fn host() -> SshHostConfig {
    SshHostConfig {
        name: "VPS".into(),
        hostname: "example.test".into(),
        user: "alice".into(),
        port: 2222,
        identity_file: Some("/private/never-sync/id_ed25519".into()),
    }
}

fn fixture() -> WorkspaceStore {
    let mut store = WorkspaceStore::new();
    store.workspaces.push(workspace("c", 1));
    store.workspaces.push(workspace("a", 2));
    store
        .session_meta
        .insert("VPS:claude:b".into(), SessionMeta::default());
    store
}

fn roundtrip(state: &SyncedSidebarState) -> SyncedSidebarState {
    let encoded = serde_json::to_string(state).unwrap();
    let decoded = serde_json::from_str(&encoded).unwrap();
    assert_eq!(state, &decoded);
    decoded
}

#[test]
fn own_browser_profile_sync_roundtrip_and_older_snapshots_default_to_shared() {
    let mut source = fixture();
    assert_eq!(
        source.set_workspace_own_browser_profile("a", true),
        Some(true)
    );
    let state = roundtrip(&export_sidebar_metadata(
        &source,
        &[],
        &Default::default(),
        100,
    ));
    let mut restored = WorkspaceStore::new();
    apply_sidebar_state(&state, &mut restored, &mut Vec::new()).unwrap();
    assert!(restored.workspace_by_id("a").unwrap().own_browser_profile);
    assert!(!restored.workspace_by_id("c").unwrap().own_browser_profile);

    let mut old = serde_json::to_value(&state).unwrap();
    for entity in old["workspaces"].as_object_mut().unwrap().values_mut() {
        entity["value"]
            .as_object_mut()
            .unwrap()
            .remove("own_browser_profile");
    }
    let old: SyncedSidebarState = serde_json::from_value(old).unwrap();
    apply_sidebar_state(&old, &mut restored, &mut Vec::new()).unwrap();
    assert!(!restored.workspace_by_id("a").unwrap().own_browser_profile);
}

#[test]
fn concurrent_workspace_renames_pin_and_new_group_survive() {
    let dir = TestDir::new();
    let original = fixture();
    let baseline = export_sidebar_state(&original, &[], &dir.0, &Default::default(), 100);
    let mut device_one = original.clone();
    device_one
        .workspaces
        .iter_mut()
        .find(|w| w.id == "a")
        .unwrap()
        .name = "Renamed A".into();
    let mut device_two = original.clone();
    device_two
        .workspaces
        .iter_mut()
        .find(|w| w.id == "c")
        .unwrap()
        .name = "Renamed C".into();
    device_two
        .session_meta
        .get_mut("VPS:claude:b")
        .unwrap()
        .pinned = true;
    device_two.groups.push(group("g"));
    device_two.favorites.insert("VPS:claude:b".into());
    let one = export_sidebar_state(&device_one, &[], &dir.0, &baseline, 200);
    let two = export_sidebar_state(&device_two, &[], &dir.0, &baseline, 300);
    assert_eq!(two.workspaces["a"].updated_at_ms, 100);
    assert_eq!(one.session_meta["VPS:claude:b"].updated_at_ms, 100);
    let merged = roundtrip(&merge_sidebar_state(&one, &two));
    assert_eq!(merged, merge_sidebar_state(&two, &one));
    assert_eq!(merged, merge_sidebar_state(&merged, &merged));
    for mut device in [device_one, device_two] {
        apply_sidebar_state(&merged, &mut device, &mut Vec::new()).unwrap();
        assert_eq!(device.workspace_by_id("a").unwrap().name, "Renamed A");
        assert_eq!(device.workspace_by_id("c").unwrap().name, "Renamed C");
        assert!(device.session_meta["VPS:claude:b"].pinned);
        assert!(device.favorites.contains("VPS:claude:b"));
        assert_eq!(device.groups, vec![group("g")]);
        assert_eq!(
            export_sidebar_state(&device, &[], &dir.0, &merged, 400),
            merged
        );
    }
}

#[test]
fn deleting_workspaces_groups_pins_favorites_and_hosts_keeps_tombstones() {
    let dir = TestDir::new();
    let mut store = fixture();
    store.groups.push(group("g"));
    store.session_meta.get_mut("VPS:claude:b").unwrap().pinned = true;
    store.favorites.insert("VPS:claude:b".into());
    let original = store.clone();
    let baseline = export_sidebar_state(&store, &[host()], &dir.0, &Default::default(), 100);
    store.workspaces.retain(|w| w.id != "a");
    store.groups.clear();
    store.session_meta.clear();
    store.favorites.clear();
    let deleted = roundtrip(&export_sidebar_state(&store, &[], &dir.0, &baseline, 200));
    assert_eq!(deleted.workspaces["a"].deleted_at_ms, Some(200));
    assert_eq!(deleted.groups["g"].deleted_at_ms, Some(200));
    assert_eq!(
        deleted.session_meta["VPS:claude:b"].deleted_at_ms,
        Some(200)
    );
    assert_eq!(deleted.favorites["VPS:claude:b"].deleted_at_ms, Some(200));
    assert_eq!(deleted.hosts["VPS"].deleted_at_ms, Some(200));
    assert!(deleted.hosts["VPS"].value.is_none());
    for merged in [
        merge_sidebar_state(&deleted, &baseline),
        merge_sidebar_state(&baseline, &deleted),
    ] {
        let mut restored = original.clone();
        let mut hosts = vec![host()];
        apply_sidebar_state(&merged, &mut restored, &mut hosts).unwrap();
        assert_eq!(restored, store);
        assert!(hosts.is_empty());
        let later = export_sidebar_state(&restored, &hosts, &dir.0, &merged, 900);
        assert_eq!(later, merged);
    }
}

#[test]
fn newer_recreation_supersedes_older_tombstones() {
    let dir = TestDir::new();
    let mut store = fixture();
    store.groups.push(group("g"));
    store.favorites.insert("VPS:claude:b".into());
    let original = store.clone();
    let baseline = export_sidebar_state(&store, &[host()], &dir.0, &Default::default(), 100);
    store.workspaces.retain(|w| w.id != "a");
    store.groups.clear();
    store.session_meta.clear();
    store.favorites.clear();
    let deleted = export_sidebar_state(&store, &[], &dir.0, &baseline, 200);
    let recreated = export_sidebar_state(&original, &[host()], &dir.0, &deleted, 300);
    let merged = roundtrip(&merge_sidebar_state(&deleted, &recreated));
    assert_eq!(merged, recreated);
    assert_eq!(merged.workspaces["a"].deleted_at_ms, None);
    assert_eq!(merged.workspaces["a"].updated_at_ms, 300);
    apply_sidebar_state(&merged, &mut store, &mut Vec::new()).unwrap();
    assert_eq!(store, original);
}

#[test]
fn tombstone_effective_clock_and_equal_clock_delete_take_precedence() {
    let dir = TestDir::new();
    let store = fixture();
    let mut live = export_sidebar_state(&store, &[], &dir.0, &Default::default(), 100);
    let mut deleted = live.clone();
    let tombstone = deleted.workspaces.get_mut("a").unwrap();
    tombstone.updated_at_ms = 10;
    tombstone.deleted_at_ms = Some(200);
    // A tombstone remains deleted even if an older writer left its value behind.
    for timestamp in [199, 200] {
        live.workspaces.get_mut("a").unwrap().updated_at_ms = timestamp;
        assert_eq!(
            merge_sidebar_state(&live, &deleted).workspaces["a"],
            deleted.workspaces["a"]
        );
        assert_eq!(
            merge_sidebar_state(&deleted, &live).workspaces["a"],
            deleted.workspaces["a"]
        );
    }
    live.workspaces.get_mut("a").unwrap().updated_at_ms = 201;
    assert_eq!(
        merge_sidebar_state(&live, &deleted).workspaces["a"],
        live.workspaces["a"]
    );
    deleted.workspaces.get_mut("a").unwrap().updated_at_ms = 250;
    assert_eq!(
        merge_sidebar_state(&live, &deleted).workspaces["a"],
        deleted.workspaces["a"]
    );
}

#[test]
fn equal_clock_updates_converge_and_merge_is_associative() {
    let dir = TestDir::new();
    let one = export_sidebar_state(&fixture(), &[], &dir.0, &Default::default(), 100);
    let mut two = one.clone();
    two.workspaces
        .get_mut("a")
        .unwrap()
        .value
        .as_mut()
        .unwrap()
        .name = "Different".into();
    let mut three = one.clone();
    three.workspaces.get_mut("a").unwrap().deleted_at_ms = Some(100);
    three.workspaces.get_mut("a").unwrap().value = None;
    assert_eq!(
        merge_sidebar_state(&one, &two),
        merge_sidebar_state(&two, &one)
    );
    assert_eq!(
        merge_sidebar_state(&merge_sidebar_state(&one, &two), &three),
        merge_sidebar_state(&one, &merge_sidebar_state(&two, &three))
    );
}

#[test]
fn unchanged_exports_keep_clocks_and_clock_rollback_still_records_edits() {
    let dir = TestDir::new();
    let mut store = fixture();
    let baseline = export_sidebar_state(&store, &[host()], &dir.0, &Default::default(), 100);
    assert_eq!(
        export_sidebar_state(&store, &[host()], &dir.0, &baseline, 999),
        baseline
    );
    store
        .workspaces
        .iter_mut()
        .find(|w| w.id == "a")
        .unwrap()
        .name = "New".into();
    let changed = export_sidebar_state(&store, &[host()], &dir.0, &baseline, 50);
    assert_eq!(changed.workspaces["a"].updated_at_ms, 101);
    assert_eq!(changed.workspaces["c"].updated_at_ms, 100);
    assert_eq!(merge_sidebar_state(&baseline, &changed), changed);
}

#[test]
fn export_merge_apply_roundtrip_preserves_sidebar_and_existing_persistence() {
    let dir = TestDir::new();
    let icon_dir = dir.0.join("favicons");
    std::fs::create_dir_all(&icon_dir).unwrap();
    let icon = b"favicon bytes transferred separately";
    let filename = format!("{}.png", favicon_sha256_hex(icon));
    std::fs::write(icon_dir.join(&filename), icon).unwrap();
    let mut source = fixture();
    let a = source.workspaces.iter_mut().find(|w| w.id == "a").unwrap();
    a.folders = vec![
        WorkspaceFolder {
            host: Some("VPS".into()),
            path: "/home/alice/project".into(),
        },
        WorkspaceFolder {
            host: None,
            path: "C:/code/project".into(),
        },
    ];
    a.favicon = Some(filename.clone());
    a.color = Some("#abcdef".into());
    a.last_active_session = Some("VPS:claude:b".into());
    source.groups.push(group("g"));
    let meta = source.session_meta.get_mut("VPS:claude:b").unwrap();
    meta.favicon = Some(filename.clone());
    meta.workspace_id = Some("a".into());
    meta.group_id = Some("g".into());
    meta.starred_group_id = Some("g".into());
    meta.pinned = true;
    meta.starred_pinned = true;
    meta.pin_overridden = true;
    meta.starred_pin_overridden = true;
    meta.manual_order = Some(7);
    meta.starred_manual_order = Some(3);
    meta.hibernated_indefinitely = true;
    source.favorites.insert("VPS:claude:b".into());
    source.inbox_settings.frequent_first = false;
    source.session_titles.insert(
        "VPS:claude:b".into(),
        SessionTitleOverride {
            title: "LOCAL TITLE MUST NOT SYNC".into(),
            manual: true,
        },
    );
    source.reactions.insert(
        "VPS:claude:b".into(),
        vec![StoredReaction {
            message_id: "LOCAL MESSAGE MUST NOT SYNC".into(),
            emoji: "ok".into(),
        }],
    );
    let baseline = export_sidebar_state(&source, &[host()], &icon_dir, &Default::default(), 100);
    let json = serde_json::to_string(&baseline).unwrap();
    for forbidden in [
        "identity_file",
        "/private/never-sync",
        "PRIVATE KEY",
        "LOCAL TITLE",
        "LOCAL MESSAGE",
        "transcript",
    ] {
        assert!(!json.contains(forbidden), "exported {forbidden}");
    }
    let merged = roundtrip(&merge_sidebar_state(&baseline, &Default::default()));
    let mut restored = WorkspaceStore::new();
    // Applying sidebar data must not overwrite local-only state already on this device.
    restored.session_titles = source.session_titles.clone();
    restored.reactions = source.reactions.clone();
    let mut hosts = vec![host()];
    apply_sidebar_state(&merged, &mut restored, &mut hosts).unwrap();
    assert_eq!(restored, source);
    assert_eq!(hosts, vec![host()]);
    assert_eq!(merged.favicon_hashes[&filename], favicon_sha256_hex(icon));
    assert_eq!(std::fs::read(icon_dir.join(&filename)).unwrap(), icon);
    let workspace_file = dir.0.join("workspaces.json");
    restored.save_to(&workspace_file).unwrap();
    assert_eq!(WorkspaceStore::load_from(&workspace_file).unwrap(), source);
    let settings = MultibotSettings {
        ssh_hosts: hosts,
        ..Default::default()
    };
    let settings_file = dir.0.join("settings.json");
    settings.save_to(&settings_file).unwrap();
    assert_eq!(
        MultibotSettings::load_from(&settings_file).unwrap(),
        settings
    );
    assert!(
        !std::fs::read_to_string(workspace_file)
            .unwrap()
            .contains("schema_version")
    );
    assert!(
        !std::fs::read_to_string(settings_file)
            .unwrap()
            .contains("updated_at_ms")
    );
}

#[test]
fn host_import_never_copies_keys_and_drops_key_on_endpoint_change() {
    let dir = TestDir::new();
    let mut state = export_sidebar_state(&fixture(), &[host()], &dir.0, &Default::default(), 100);
    let mut hosts = Vec::new();
    apply_sidebar_state(&state, &mut WorkspaceStore::new(), &mut hosts).unwrap();
    assert_eq!(hosts[0].identity_file, None);
    hosts[0].identity_file = host().identity_file;
    state
        .hosts
        .get_mut("VPS")
        .unwrap()
        .value
        .as_mut()
        .unwrap()
        .hostname = "other.test".into();
    apply_sidebar_state(&state, &mut WorkspaceStore::new(), &mut hosts).unwrap();
    assert_eq!(hosts[0].hostname, "other.test");
    assert_eq!(hosts[0].identity_file, None);
    let mut json = serde_json::to_value(state.hosts["VPS"].value.as_ref().unwrap()).unwrap();
    json["identity_file"] = serde_json::json!("secret");
    assert!(serde_json::from_value::<SyncedHost>(json).is_err());
}

#[test]
fn auto_deploy_preference_survives_export_without_changing_local_settings() {
    let dir = TestDir::new();
    let store = fixture();
    let mut state = export_sidebar_state(&store, &[host()], &dir.0, &Default::default(), 100);
    state
        .hosts
        .get_mut("VPS")
        .unwrap()
        .value
        .as_mut()
        .unwrap()
        .auto_deploy = false;
    assert_eq!(
        export_sidebar_state(&store, &[host()], &dir.0, &state, 200),
        state
    );
}

#[test]
fn inbox_split_order_and_general_switch_sync_across_devices() {
    let dir = TestDir::new();
    let mut store = fixture();
    let baseline = export_sidebar_state(&store, &[], &dir.0, &Default::default(), 100);
    store.inbox_settings.general = false;
    store.inbox_settings.split_order = vec!["__all__".into(), "general".into()];
    let changed = export_sidebar_state(&store, &[], &dir.0, &baseline, 200);
    let mut other = fixture();
    apply_sidebar_state(
        &merge_sidebar_state(&baseline, &changed),
        &mut other,
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(other.inbox_settings, store.inbox_settings);
}

#[test]
fn inbox_settings_merge_and_tombstone_reset() {
    let dir = TestDir::new();
    let store = fixture();
    let baseline = export_sidebar_state(&store, &[], &dir.0, &Default::default(), 100);
    let mut changed = baseline.clone();
    let inbox = changed.inbox_splits.as_mut().unwrap();
    inbox.value.as_mut().unwrap().frequent = false;
    inbox.updated_at_ms = 200;
    let mut restored = store.clone();
    apply_sidebar_state(
        &merge_sidebar_state(&baseline, &changed),
        &mut restored,
        &mut Vec::new(),
    )
    .unwrap();
    assert!(!restored.inbox_settings.frequent);
    let inbox = changed.inbox_splits.as_mut().unwrap();
    inbox.deleted_at_ms = Some(300);
    inbox.value = None;
    apply_sidebar_state(&changed, &mut restored, &mut Vec::new()).unwrap();
    assert_eq!(restored.inbox_settings, InboxSplitSettings::default());
    let exported = export_sidebar_state(&restored, &[], &dir.0, &changed, 400);
    assert_eq!(exported.inbox_splits.unwrap().deleted_at_ms, None);
}

#[test]
fn false_favorite_unpins_and_absent_keys_do_not_delete() {
    let dir = TestDir::new();
    let mut store = fixture();
    store.favorites.insert("VPS:claude:b".into());
    let mut state = export_sidebar_state(&store, &[], &dir.0, &Default::default(), 100);
    state.favorites.get_mut("VPS:claude:b").unwrap().value = Some(false);
    state.workspaces.clear();
    state.session_meta.clear();
    let workspaces = store.workspaces.clone();
    apply_sidebar_state(&state, &mut store, &mut Vec::new()).unwrap();
    assert!(store.favorites.is_empty());
    assert_eq!(store.workspaces, workspaces);
    assert!(store.session_meta.contains_key("VPS:claude:b"));
}

#[test]
fn invalid_snapshot_is_rejected_before_any_mutation() {
    let dir = TestDir::new();
    let store = fixture();
    let baseline = export_sidebar_state(&store, &[host()], &dir.0, &Default::default(), 100);
    let mut bad_states = Vec::new();
    let mut bad = baseline.clone();
    bad.schema_version = 2;
    bad_states.push(bad);
    let mut bad = baseline.clone();
    bad.workspaces.get_mut("a").unwrap().id = "wrong".into();
    bad_states.push(bad);
    let mut bad = baseline.clone();
    bad.groups.insert(
        "g".into(),
        SyncEntity {
            id: "g".into(),
            updated_at_ms: 200,
            deleted_at_ms: None,
            value: None,
        },
    );
    bad_states.push(bad);
    let mut bad = baseline.clone();
    bad.workspaces
        .get_mut("a")
        .unwrap()
        .value
        .as_mut()
        .unwrap()
        .id = "wrong".into();
    bad_states.push(bad);
    let mut bad = baseline.clone();
    bad.favicon_hashes
        .insert("../outside.png".into(), "a".repeat(64));
    bad_states.push(bad);
    let mut bad = baseline;
    bad.favicon_hashes.insert("icon.png".into(), "A".repeat(64));
    bad_states.push(bad);
    for bad in bad_states {
        let mut actual = store.clone();
        let mut hosts = vec![host()];
        assert!(apply_sidebar_state(&bad, &mut actual, &mut hosts).is_err());
        assert_eq!(actual, store);
        assert_eq!(hosts, vec![host()]);
    }
}

#[test]
fn favicon_hashes_are_full_lowercase_sha256_and_deterministically_listed() {
    assert_eq!(
        favicon_sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        favicon_sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    let dir = TestDir::new();
    assert!(list_favicon_hashes(&dir.0.join("missing")).is_empty());
    std::fs::write(dir.0.join("z.png"), b"abc").unwrap();
    std::fs::write(dir.0.join("a.ico"), b"").unwrap();
    std::fs::write(dir.0.join("bad..png"), b"ignored").unwrap();
    std::fs::create_dir(dir.0.join("directory.png")).unwrap();
    let oversized = std::fs::File::create(dir.0.join("oversized.png")).unwrap();
    oversized.set_len(20 * 1024 * 1024 + 1).unwrap();
    let hashes = list_favicon_hashes(&dir.0);
    assert_eq!(
        hashes.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["a.ico", "z.png"]
    );
    assert_eq!(hashes["z.png"], favicon_sha256_hex(b"abc"));
    assert_eq!(hashes["a.ico"], favicon_sha256_hex(b""));
}

#[cfg(unix)]
#[test]
fn favicon_listing_does_not_follow_symlinks() {
    let dir = TestDir::new();
    let outside = TestDir::new();
    std::fs::write(outside.0.join("secret"), b"not an icon").unwrap();
    std::os::unix::fs::symlink(outside.0.join("secret"), dir.0.join("link.png")).unwrap();
    assert!(list_favicon_hashes(&dir.0).is_empty());
}

#[test]
fn section_collapse_and_inbox_edits_converge_without_reclocking() {
    let mut one = fixture();
    let base = export_sidebar_metadata(&one, &[], &Default::default(), 100);
    let mut two = one.clone();
    one.pinned_section_collapsed = true;
    one.recents_section_collapsed = true;
    one.rooms_section_collapsed = true;
    one.unread_boundaries.insert(
        "VPS:claude:a".into(),
        UnreadBoundary {
            last_read_assistant_id: Some("message-a".into()),
            last_read_ms: 150,
            manual_unread: Some(false),
        },
    );
    two.unread_boundaries.insert(
        "VPS:claude:b".into(),
        UnreadBoundary {
            manual_unread: Some(true),
            ..Default::default()
        },
    );
    two.waiting_sessions.insert(
        "VPS:claude:b".into(),
        WaitingEntry {
            archived_at_ms: 160,
            last_activity_ms: 155,
            last_assistant_id: Some("message-b".into()),
            was_unread: true,
            quiet_at_archive: true,
            approval_at_archive: true,
        },
    );
    two.inbox_excluded.insert("VPS:claude:c".into());
    let a = export_sidebar_metadata(&one, &[], &base, 200);
    let b = export_sidebar_metadata(&two, &[], &base, 300);
    assert_eq!(b.section_collapse, base.section_collapse);
    let merged = roundtrip(&merge_sidebar_state(&a, &b));
    assert_eq!(merged, merge_sidebar_state(&b, &a));
    for device in [&mut one, &mut two] {
        apply_sidebar_state(&merged, device, &mut Vec::new()).unwrap();
        assert!(device.pinned_section_collapsed);
        assert!(device.recents_section_collapsed);
        assert!(device.rooms_section_collapsed);
        assert_eq!(device.unread_boundaries.len(), 2);
        assert_eq!(device.unread_boundaries["VPS:claude:a"].last_read_ms, 150);
        assert_eq!(
            device.unread_boundaries["VPS:claude:b"].manual_unread,
            Some(true)
        );
        assert!(device.waiting_sessions["VPS:claude:b"].approval_at_archive);
        assert!(device.inbox_excluded.contains("VPS:claude:c"));
        assert_eq!(export_sidebar_metadata(device, &[], &merged, 400), merged);
    }
    assert_eq!(one, two);
}

#[test]
fn equal_clock_inbox_winners_match_worker_canonical_field_order() {
    let mut json = serde_json::to_value(SyncedSidebarState::default()).unwrap();
    json["section_collapse"] =
        serde_json::json!({"id":"section_collapse", "updated_at_ms":100, "value":{"recents":true}});
    json["unread_boundaries"] = serde_json::json!({"a":{"id":"a", "updated_at_ms":100, "value":{"last_read_assistant_id":"message-1", "manual_unread":true}}});
    json["waiting_sessions"] = serde_json::json!({"a":{"id":"a", "updated_at_ms":100, "value":{"archived_at_ms":100, "approval_at_archive":true}}});
    json["inbox_excluded"] =
        serde_json::json!({"a":{"id":"a", "updated_at_ms":100, "value":false}});
    let a: SyncedSidebarState = serde_json::from_value(json.clone()).unwrap();
    json["section_collapse"]["value"] = serde_json::json!({"pinned":true});
    json["unread_boundaries"]["a"]["value"] =
        serde_json::json!({"last_read_assistant_id":"message-2", "manual_unread":false});
    json["waiting_sessions"]["a"]["value"] =
        serde_json::json!({"archived_at_ms":100, "quiet_at_archive":true});
    json["inbox_excluded"]["a"]["value"] = serde_json::json!(true);
    let b: SyncedSidebarState = serde_json::from_value(json).unwrap();
    let merged = merge_sidebar_state(&a, &b);
    assert_eq!(merged, merge_sidebar_state(&b, &a));
    assert_eq!(merged, b);
    let mut deleted = merged.clone();
    let section = deleted.section_collapse.as_mut().unwrap();
    section.deleted_at_ms = Some(100);
    section.value = None;
    let unread = deleted.unread_boundaries.get_mut("a").unwrap();
    unread.deleted_at_ms = Some(100);
    unread.value = None;
    let waiting = deleted.waiting_sessions.get_mut("a").unwrap();
    waiting.deleted_at_ms = Some(100);
    waiting.value = None;
    let excluded = deleted.inbox_excluded.get_mut("a").unwrap();
    excluded.deleted_at_ms = Some(100);
    excluded.value = None;
    assert_eq!(merge_sidebar_state(&merged, &deleted), deleted);
    assert_eq!(merge_sidebar_state(&deleted, &merged), deleted);
}

#[test]
fn inbox_removals_keep_tombstones_and_newer_recreation_wins() {
    let key = "VPS:claude:b";
    let mut store = fixture();
    store
        .unread_boundaries
        .insert(key.into(), UnreadBoundary::default());
    store
        .waiting_sessions
        .insert(key.into(), WaitingEntry::default());
    store.inbox_excluded.insert(key.into());
    let original = store.clone();
    let base = export_sidebar_metadata(&store, &[], &Default::default(), 100);
    store.unread_boundaries.clear();
    store.waiting_sessions.clear();
    store.inbox_excluded.clear();
    let deleted = export_sidebar_metadata(&store, &[], &base, 50);
    assert_eq!(deleted.unread_boundaries[key].deleted_at_ms, Some(101));
    assert_eq!(deleted.waiting_sessions[key].deleted_at_ms, Some(101));
    assert_eq!(deleted.inbox_excluded[key].deleted_at_ms, Some(101));
    assert!(deleted.unread_boundaries[key].value.is_none());
    assert!(deleted.waiting_sessions[key].value.is_none());
    assert!(deleted.inbox_excluded[key].value.is_none());
    for merged in [
        merge_sidebar_state(&base, &deleted),
        merge_sidebar_state(&deleted, &base),
    ] {
        let mut stale = original.clone();
        apply_sidebar_state(&merged, &mut stale, &mut Vec::new()).unwrap();
        assert_eq!(stale, store);
        assert_eq!(export_sidebar_metadata(&stale, &[], &merged, 900), merged);
    }
    let recreated = export_sidebar_metadata(&original, &[], &deleted, 50);
    assert_eq!(recreated.unread_boundaries[key].updated_at_ms, 102);
    assert_eq!(recreated.waiting_sessions[key].updated_at_ms, 102);
    assert_eq!(recreated.inbox_excluded[key].updated_at_ms, 102);
    assert_eq!(merge_sidebar_state(&deleted, &recreated), recreated);
    apply_sidebar_state(&recreated, &mut store, &mut Vec::new()).unwrap();
    assert_eq!(store, original);
}

#[test]
fn old_v1_snapshots_preserve_local_inbox_and_section_defaults() {
    let mut store = fixture();
    store.pinned_section_collapsed = true;
    store.recents_section_collapsed = true;
    store.rooms_section_collapsed = true;
    store
        .unread_boundaries
        .insert("a".into(), UnreadBoundary::default());
    store
        .waiting_sessions
        .insert("b".into(), WaitingEntry::default());
    store.inbox_excluded.insert("c".into());
    let original = store.clone();
    let mut json = serde_json::to_value(SyncedSidebarState::default()).unwrap();
    for field in [
        "section_collapse",
        "unread_boundaries",
        "waiting_sessions",
        "inbox_excluded",
    ] {
        json.as_object_mut().unwrap().remove(field);
    }
    let old: SyncedSidebarState = serde_json::from_value(json).unwrap();
    assert_eq!(old, SyncedSidebarState::default());
    apply_sidebar_state(&old, &mut store, &mut Vec::new()).unwrap();
    assert_eq!(store, original);
    let mut reset = export_sidebar_metadata(&store, &[], &old, 100);
    let section = reset.section_collapse.as_mut().unwrap();
    section.deleted_at_ms = Some(200);
    // Tombstones reset all sections even when a stale value remains attached.
    reset.inbox_excluded.get_mut("c").unwrap().value = Some(false);
    apply_sidebar_state(&reset, &mut store, &mut Vec::new()).unwrap();
    assert!(!store.pinned_section_collapsed);
    assert!(!store.recents_section_collapsed);
    assert!(!store.rooms_section_collapsed);
    assert!(store.inbox_excluded.is_empty());
    assert_eq!(
        serde_json::from_str::<SidebarSectionCollapse>("{}").unwrap(),
        SidebarSectionCollapse::default()
    );
    assert_eq!(
        serde_json::from_str::<UnreadBoundary>("{}").unwrap(),
        UnreadBoundary::default()
    );
    assert_eq!(
        serde_json::from_str::<WaitingEntry>(r#"{"archived_at_ms":0}"#).unwrap(),
        WaitingEntry::default()
    );
}

#[test]
fn invalid_inbox_entities_are_rejected_before_mutation() {
    let store = fixture();
    let base = export_sidebar_metadata(&store, &[], &Default::default(), 100);
    let mut bad = base.clone();
    bad.section_collapse.as_mut().unwrap().id = "wrong".into();
    let mut missing = base.clone();
    missing.section_collapse.as_mut().unwrap().value = None;
    let mut unread = base.clone();
    unread.unread_boundaries.insert(
        "a".into(),
        SyncEntity {
            id: "wrong".into(),
            updated_at_ms: 100,
            deleted_at_ms: None,
            value: Some(UnreadBoundary::default()),
        },
    );
    let mut waiting = base.clone();
    waiting.waiting_sessions.insert(
        "a".into(),
        SyncEntity {
            id: "a".into(),
            updated_at_ms: 100,
            deleted_at_ms: None,
            value: None,
        },
    );
    let mut excluded = base;
    excluded.inbox_excluded.insert(
        "a".into(),
        SyncEntity {
            id: "wrong".into(),
            updated_at_ms: 100,
            deleted_at_ms: None,
            value: Some(true),
        },
    );
    for state in [bad, missing, unread, waiting, excluded] {
        let mut actual = store.clone();
        assert!(apply_sidebar_state(&state, &mut actual, &mut Vec::new()).is_err());
        assert_eq!(actual, store);
    }
    assert!(serde_json::from_str::<SidebarSectionCollapse>(r#"{"title":"private"}"#).is_err());
    assert!(serde_json::from_str::<UnreadBoundary>(r#"{"text":"private"}"#).is_err());
    assert!(
        serde_json::from_str::<WaitingEntry>(r#"{"archived_at_ms":0,"identity_file":"private"}"#)
            .is_err()
    );
}

#[test]
fn favicon_manifests_union_and_conflicts_converge() {
    let mut one = SyncedSidebarState::default();
    one.favicon_hashes.insert("one.png".into(), "a".repeat(64));
    let mut two = SyncedSidebarState::default();
    two.favicon_hashes.insert("two.png".into(), "b".repeat(64));
    two.favicon_hashes.insert("one.png".into(), "c".repeat(64));
    let merged = roundtrip(&merge_sidebar_state(&one, &two));
    assert_eq!(merged, merge_sidebar_state(&two, &one));
    assert_eq!(merged.favicon_hashes.len(), 2);
    assert_eq!(merged.favicon_hashes["one.png"], "c".repeat(64));
}

fn synced_workspace(id: &str, name: &str, clock: i64) -> SyncEntity<Workspace> {
    SyncEntity {
        id: id.into(),
        updated_at_ms: clock,
        deleted_at_ms: None,
        value: Some(Workspace {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        }),
    }
}

#[test]
fn reconcile_deduplicates_same_name_workspaces_and_migrates_sessions_groups_folders_and_split_order()
{
    let mut store = WorkspaceStore::new();
    store.workspaces.push(Workspace {
        id: "Vstack".into(),
        name: "Vstack".into(),
        position: 1,
        ..Default::default()
    });
    store.workspaces.push(Workspace {
        id: "ws-3258437-0".into(),
        name: " vstack ".into(),
        position: 2,
        folders: vec![WorkspaceFolder {
            host: None,
            path: "/stack".into(),
        }],
        own_browser_profile: true,
        ..Default::default()
    });
    store.workspaces.push(Workspace {
        id: "ws-460962812-0".into(),
        name: "Hypertask".into(),
        position: 3,
        color: Some("#abcdef".into()),
        ..Default::default()
    });
    store.workspaces.push(Workspace {
        id: "hypertask".into(),
        name: "Hypertask".into(),
        position: 4,
        ..Default::default()
    });
    store.session_meta.insert(
        "vps:claude:vstack-a".into(),
        SessionMeta {
            workspace_id: Some("Vstack".into()),
            ..Default::default()
        },
    );
    store.session_meta.insert(
        "vps:claude:vstack-b".into(),
        SessionMeta {
            workspace_id: Some("Vstack".into()),
            ..Default::default()
        },
    );
    store.session_meta.insert(
        "vps:claude:legacy-vstack".into(),
        SessionMeta {
            workspace_id: Some("ws-3258437-0".into()),
            group_id: Some("legacy-group".into()),
            ..Default::default()
        },
    );
    store.session_meta.insert(
        "vps:claude:hypertask-a".into(),
        SessionMeta {
            workspace_id: Some("ws-460962812-0".into()),
            ..Default::default()
        },
    );
    store.session_meta.insert(
        "vps:claude:hypertask-b".into(),
        SessionMeta {
            workspace_id: Some("ws-460962812-0".into()),
            ..Default::default()
        },
    );
    store.groups.push(SessionGroup {
        id: "legacy-group".into(),
        name: "Legacy".into(),
        color: None,
        collapsed: false,
        workspace_id: "ws-3258437-0".into(),
        position: 0,
    });
    store.inbox_settings.split_order = vec![
        "__all__".into(),
        "ws-3258437-0".into(),
        "Vstack".into(),
        "ws-3258437-0".into(),
    ];

    let mut state = SyncedSidebarState::default();
    for (id, name, clock) in [
        ("Vstack", "Vstack", 3000),
        ("ws-3258437-0", " vstack ", 1000),
        ("ws-460962812-0", "Hypertask", 1000),
        ("hypertask", "Hypertask", 3000),
    ] {
        state
            .workspaces
            .insert(id.into(), synced_workspace(id, name, clock));
    }

    assert!(reconcile_synced_workspaces(&state, &mut store));

    let ids: Vec<&str> = store
        .workspaces
        .iter()
        .map(|workspace| workspace.id.as_str())
        .collect();
    assert!(ids.contains(&"Vstack"));
    assert!(ids.contains(&"ws-460962812-0"));
    assert!(!ids.contains(&"ws-3258437-0"));
    assert!(!ids.contains(&"hypertask"));
    let survivor = store.workspace_by_id("Vstack").unwrap();
    assert!(survivor.own_browser_profile);
    assert_eq!(
        survivor.folders,
        vec![WorkspaceFolder {
            host: None,
            path: "/stack".into(),
        }]
    );
    assert_eq!(
        store.session_meta["vps:claude:legacy-vstack"]
            .workspace_id
            .as_deref(),
        Some("Vstack")
    );
    assert_eq!(
        store.session_meta["vps:claude:hypertask-a"]
            .workspace_id
            .as_deref(),
        Some("ws-460962812-0")
    );
    assert_eq!(store.groups[0].workspace_id, "Vstack");
    assert_eq!(
        store.inbox_settings.split_order,
        vec!["__all__".to_string(), "Vstack".to_string()]
    );
    for (index, workspace) in store.workspaces.iter().enumerate() {
        assert_eq!(workspace.position, index);
    }
    assert!(!reconcile_synced_workspaces(&state, &mut store));
}

#[test]
fn reconcile_dedup_tombstone_matching_survivor_name_never_deletes_survivor() {
    let mut store = WorkspaceStore::new();
    store.workspaces.push(Workspace {
        id: "ws-460962812-0".into(),
        name: "Hypertask".into(),
        position: 1,
        ..Default::default()
    });
    store.workspaces.push(Workspace {
        id: "hypertask".into(),
        name: "Hypertask".into(),
        position: 2,
        ..Default::default()
    });
    for key in ["vps:claude:hypertask-a", "vps:claude:hypertask-b"] {
        store.session_meta.insert(
            key.into(),
            SessionMeta {
                workspace_id: Some("ws-460962812-0".into()),
                ..Default::default()
            },
        );
    }

    let mut round1 = SyncedSidebarState::default();
    let mut survivor_entity = synced_workspace("ws-460962812-0", "Hypertask", 1000);
    survivor_entity.value.as_mut().unwrap().position = 1;
    round1
        .workspaces
        .insert("ws-460962812-0".into(), survivor_entity);
    let mut duplicate_entity = synced_workspace("hypertask", "Hypertask", 2000);
    duplicate_entity.value.as_mut().unwrap().position = 2;
    round1
        .workspaces
        .insert("hypertask".into(), duplicate_entity);

    assert!(reconcile_synced_workspaces(&round1, &mut store));
    assert!(store.workspace_by_id("ws-460962812-0").is_some());
    assert!(store.workspace_by_id("hypertask").is_none());

    // Exporting the deduplicated store tombstones the loser ID one second later while the
    // survivor keeps its older clock, which is the exact shape that used to delete it.
    let round2 = export_sidebar_metadata(&store, &[], &round1, 3000);
    assert_eq!(round2.workspaces["hypertask"].deleted_at_ms, Some(3000));
    assert_eq!(round2.workspaces["ws-460962812-0"].updated_at_ms, 1000);
    assert!(
        round2.workspaces["ws-460962812-0"]
            .deleted_at_ms
            .is_none()
    );

    apply_sidebar_state(&round2, &mut store, &mut Vec::new()).unwrap();
    assert!(!reconcile_synced_workspaces(&round2, &mut store));
    let survivor = store
        .workspace_by_id("ws-460962812-0")
        .expect("dedup survivor must survive the loser tombstone");
    assert_eq!(survivor.name, "Hypertask");
    let kept = store
        .session_meta
        .values()
        .filter(|meta| meta.workspace_id.as_deref() == Some("ws-460962812-0"))
        .count();
    assert_eq!(kept, 2);
}

#[test]
fn reconcile_synced_hosts_deduplicates_same_endpoint_keeping_newest_label_and_identity_file() {
    let mut hosts = vec![
        SshHostConfig {
            name: "Server 1".into(),
            hostname: "80.190.82.74".into(),
            user: "valentin".into(),
            port: 22,
            identity_file: Some("~/.ssh/id_ed25519".into()),
        },
        SshHostConfig {
            name: "VPS Contabo".into(),
            hostname: "80.190.82.74".into(),
            user: "valentin".into(),
            port: 22,
            identity_file: None,
        },
        SshHostConfig {
            name: "VPS Hetzner".into(),
            hostname: "46.224.218.39".into(),
            user: "valentin".into(),
            port: 22,
            identity_file: None,
        },
        SshHostConfig {
            name: "Inne CRO".into(),
            hostname: "46.224.218.39".into(),
            user: "inne".into(),
            port: 22,
            identity_file: None,
        },
    ];
    let mut state = SyncedSidebarState::default();
    for (name, hostname, user, updated_at_ms) in [
        ("Server 1", "80.190.82.74", "valentin", 1000),
        ("VPS Contabo", "80.190.82.74", "valentin", 2000),
        ("VPS Hetzner", "46.224.218.39", "valentin", 2000),
        ("Inne CRO", "46.224.218.39", "inne", 2000),
    ] {
        state.hosts.insert(
            name.into(),
            SyncEntity {
                id: name.into(),
                updated_at_ms,
                deleted_at_ms: None,
                value: Some(SyncedHost {
                    label: name.into(),
                    hostname: hostname.into(),
                    user: user.into(),
                    port: 22,
                    auto_deploy: true,
                }),
            },
        );
    }

    assert!(reconcile_synced_hosts(&state, &mut hosts));
    let names: Vec<&str> = hosts.iter().map(|host| host.name.as_str()).collect();
    // Newest label wins, and the dropped label's SSH key moves onto it.
    assert_eq!(names, vec!["VPS Contabo", "VPS Hetzner", "Inne CRO"]);
    assert_eq!(
        hosts[0].identity_file.as_deref(),
        Some("~/.ssh/id_ed25519")
    );
    // A different user on the same server is a different endpoint.
    assert_eq!(hosts[2].user, "inne");
    // Second call changes nothing.
    assert!(!reconcile_synced_hosts(&state, &mut hosts));
}

#[test]
fn reconcile_synced_hosts_is_case_insensitive_on_hostname_and_distinguishes_ports() {
    let mut hosts = vec![
        SshHostConfig {
            name: "Legacy Prod".into(),
            hostname: "HOST.EXAMPLE.COM".into(),
            user: "deploy".into(),
            port: 22,
            identity_file: None,
        },
        SshHostConfig {
            name: "Prod".into(),
            hostname: "host.example.com".into(),
            user: "deploy".into(),
            port: 22,
            identity_file: None,
        },
        SshHostConfig {
            name: "Prod Alt Port".into(),
            hostname: "host.example.com".into(),
            user: "deploy".into(),
            port: 2222,
            identity_file: None,
        },
        SshHostConfig {
            name: "Blank One".into(),
            hostname: "  ".into(),
            user: "deploy".into(),
            port: 22,
            identity_file: None,
        },
        SshHostConfig {
            name: "Blank Two".into(),
            hostname: "".into(),
            user: "deploy".into(),
            port: 22,
            identity_file: None,
        },
    ];
    let mut state = SyncedSidebarState::default();
    for (name, hostname, port, updated_at_ms) in [
        ("Legacy Prod", "HOST.EXAMPLE.COM", 22, 1000),
        ("Prod", "host.example.com", 22, 2000),
        ("Prod Alt Port", "host.example.com", 2222, 2000),
    ] {
        state.hosts.insert(
            name.into(),
            SyncEntity {
                id: name.into(),
                updated_at_ms,
                deleted_at_ms: None,
                value: Some(SyncedHost {
                    label: name.into(),
                    hostname: hostname.into(),
                    user: "deploy".into(),
                    port,
                    auto_deploy: true,
                }),
            },
        );
    }

    assert!(reconcile_synced_hosts(&state, &mut hosts));
    let names: Vec<&str> = hosts.iter().map(|host| host.name.as_str()).collect();
    // Case-only hostname difference merges; a second port and blank hostnames do not.
    assert_eq!(
        names,
        vec!["Prod", "Prod Alt Port", "Blank One", "Blank Two"]
    );
    assert!(!reconcile_synced_hosts(&state, &mut hosts));
}

fn meta_entity(id: &str, updated_at_ms: i64, value: SessionMeta) -> SyncEntity<SessionMeta> {
    SyncEntity {
        id: id.into(),
        updated_at_ms,
        deleted_at_ms: None,
        value: Some(value),
    }
}

fn meta_state(entities: Vec<SyncEntity<SessionMeta>>) -> SyncedSidebarState {
    let mut state = SyncedSidebarState::default();
    for entity in entities {
        state.session_meta.insert(entity.id.clone(), entity);
    }
    state
}

#[test]
fn stale_pin_never_erases_another_devices_human_activity() {
    let chat = "VPS:claude:product";
    // Device A worked in the chat; device B only pinned it later with an older activity clock.
    let device_a = meta_state(vec![meta_entity(
        chat,
        100,
        SessionMeta {
            last_input_ms: Some(9_000),
            last_used_ms: 9_000,
            frequent_visits_ms: vec![1_000, 9_000],
            ..Default::default()
        },
    )]);
    let device_b = meta_state(vec![meta_entity(
        chat,
        500,
        SessionMeta {
            pinned: true,
            last_input_ms: Some(2_000),
            last_used_ms: 2_000,
            frequent_visits_ms: vec![2_000, 3_000],
            ..Default::default()
        },
    )]);

    let merged = merge_sidebar_state(&device_a, &device_b);
    let value = merged.session_meta[chat].value.as_ref().unwrap();
    assert!(value.pinned, "the newer pin still wins");
    assert_eq!(merged.session_meta[chat].updated_at_ms, 500);
    assert_eq!(
        value.last_input_ms,
        Some(9_000),
        "device B's stale clock must not erase device A's newer message"
    );
    assert_eq!(value.last_used_ms, 9_000);
    assert_eq!(
        value.frequent_visits_ms,
        vec![1_000, 2_000, 3_000, 9_000],
        "both devices' visits survive"
    );

    assert_eq!(merged, merge_sidebar_state(&device_b, &device_a));
    assert_eq!(merged, merge_sidebar_state(&merged, &merged));
}

#[test]
fn session_meta_activity_merge_is_commutative_and_idempotent() {
    let one = "VPS:claude:one";
    let two = "VPS:claude:two";
    let device_a = meta_state(vec![
        meta_entity(
            one,
            100,
            SessionMeta {
                last_input_ms: None,
                last_used_ms: 40,
                frequent_visits_ms: vec![50, 10, 30],
                ..Default::default()
            },
        ),
        meta_entity(
            two,
            100,
            SessionMeta {
                last_input_ms: Some(70),
                last_used_ms: 70,
                frequent_visits_ms: vec![70],
                ..Default::default()
            },
        ),
    ]);
    let device_b = meta_state(vec![
        meta_entity(
            one,
            300,
            SessionMeta {
                pinned: true,
                last_input_ms: Some(60),
                last_used_ms: 20,
                frequent_visits_ms: vec![20, 50],
                ..Default::default()
            },
        ),
        meta_entity(
            two,
            300,
            SessionMeta {
                last_input_ms: Some(80),
                last_used_ms: 10,
                frequent_visits_ms: vec![],
                ..Default::default()
            },
        ),
    ]);

    let merged = merge_sidebar_state(&device_a, &device_b);
    assert_eq!(merged, merge_sidebar_state(&device_b, &device_a));
    assert_eq!(merged, merge_sidebar_state(&merged, &merged));

    // A device that only pinned still keeps the other device's newer message and every visit.
    let one_meta = merged.session_meta[one].value.as_ref().unwrap();
    assert!(one_meta.pinned);
    assert_eq!(one_meta.last_input_ms, Some(60));
    assert_eq!(one_meta.frequent_visits_ms, vec![10, 20, 30, 50]);
    assert_eq!(one_meta.last_used_ms, 40);

    let two_meta = merged.session_meta[two].value.as_ref().unwrap();
    assert_eq!(two_meta.last_input_ms, Some(80));
    assert_eq!(two_meta.last_used_ms, 70);
    assert_eq!(two_meta.frequent_visits_ms, vec![70]);
}

#[test]
fn session_meta_visit_merge_keeps_only_the_newest_cap_and_respects_tombstones() {
    let chat = "VPS:claude:chat";
    let cap = crate::workspaces::FREQUENT_MAX_VISITS;
    let older: Vec<i64> = (0..cap as i64).collect();
    let newer: Vec<i64> = (cap as i64..cap as i64 + 8).collect();
    let live = meta_state(vec![meta_entity(
        chat,
        100,
        SessionMeta {
            frequent_visits_ms: older.clone(),
            ..Default::default()
        },
    )]);
    let other = meta_state(vec![meta_entity(
        chat,
        200,
        SessionMeta {
            frequent_visits_ms: newer.clone(),
            ..Default::default()
        },
    )]);
    let merged = merge_sidebar_state(&live, &other);
    let visits = &merged.session_meta[chat]
        .value
        .as_ref()
        .unwrap()
        .frequent_visits_ms;
    assert_eq!(visits.len(), cap);
    // The newest stamps survive and the oldest are evicted first.
    assert_eq!(visits.first().copied(), Some(8));
    assert_eq!(visits.last().copied(), newer.last().copied());

    // A tombstone still wins on its newer clock, and merging must not resurrect a value.
    let tombstone = SyncEntity {
        id: chat.into(),
        updated_at_ms: 400,
        deleted_at_ms: Some(400),
        value: None,
    };
    let mut deleted_state = SyncedSidebarState::default();
    deleted_state
        .session_meta
        .insert(chat.to_string(), tombstone);
    let merged = merge_sidebar_state(&live, &deleted_state);
    assert!(merged.session_meta[chat].value.is_none());
    assert_eq!(merged.session_meta[chat].deleted_at_ms, Some(400));
    assert_eq!(merged, merge_sidebar_state(&deleted_state, &live));
}

/// `General`, `Hypertask` with its `grp-2` section, and one more real workspace. The section has
/// a member because moving any chat prunes empty sections.
fn hypertask_store() -> WorkspaceStore {
    let mut store = WorkspaceStore::new();
    store.workspaces.push(workspace("ws-hypertask-1", 1));
    store.workspaces.push(workspace("ws-other", 2));
    store.groups.push(SessionGroup {
        workspace_id: "ws-hypertask-1".into(),
        ..group("grp-2")
    });
    store.session_meta.insert(
        "VPS:claude:member".into(),
        SessionMeta {
            workspace_id: Some("ws-hypertask-1".into()),
            group_id: Some("grp-2".into()),
            ..Default::default()
        },
    );
    store
}

#[test]
fn activity_on_another_device_never_reverts_a_workspace_move() {
    let chat = "VPS:claude:moved";
    let mut device_a = hypertask_store();
    device_a.assign_session_workspace(chat, "general");
    // The shared journal comes from an older build, so nothing carries a workspace clock yet.
    let baseline = export_sidebar_metadata(&device_a, &[], &Default::default(), 100)
        .without_workspace_clocks()
        .unwrap();
    let mut device_b = device_a.clone();

    device_a.assign_session_workspace(chat, "ws-hypertask-1");
    let a = export_sidebar_metadata(&device_a, &[], &baseline, 1_000);
    let meta = device_b.session_meta.get_mut(chat).unwrap();
    meta.last_used_ms = 2_000;
    meta.last_input_ms = Some(1_990);
    meta.frequent_visits_ms = vec![2_000];
    let b = export_sidebar_metadata(&device_b, &[], &baseline, 2_000);
    assert_eq!(b.session_meta[chat].updated_at_ms, 2_000);

    let merged = roundtrip(&merge_sidebar_state(&a, &b));
    assert_eq!(merged, merge_sidebar_state(&b, &a));
    let value = merged.session_meta[chat].value.as_ref().unwrap();
    assert_eq!(value.workspace_id.as_deref(), Some("ws-hypertask-1"));
    assert_eq!(value.workspace_updated_at_ms, Some(1_000));
    assert_eq!(value.last_used_ms, 2_000);
    assert_eq!(value.last_input_ms, Some(1_990));
    assert_eq!(value.frequent_visits_ms, vec![2_000]);
}

#[test]
fn first_visit_on_another_device_never_reverts_a_workspace_move() {
    let chat = "VPS:claude:new";
    let mut device_a = hypertask_store();
    let baseline = export_sidebar_metadata(&device_a, &[], &Default::default(), 100);
    let mut device_b = device_a.clone();
    device_a.assign_session_workspace(chat, "ws-hypertask-1");
    device_b.record_session_view(chat, 2_000);
    let a = export_sidebar_metadata(&device_a, &[], &baseline, 1_000);
    let b = export_sidebar_metadata(&device_b, &[], &baseline, 2_000);
    let merged = merge_sidebar_state(&a, &b);
    assert_eq!(
        merged.session_meta[chat]
            .value
            .as_ref()
            .unwrap()
            .workspace_id
            .as_deref(),
        Some("ws-hypertask-1")
    );
}

#[test]
fn workspace_clock_advances_only_when_the_assignment_changes() {
    let chat = "VPS:claude:chat";
    let clock = |state: &SyncedSidebarState| {
        state.session_meta[chat]
            .value
            .as_ref()
            .unwrap()
            .workspace_updated_at_ms
    };
    let mut store = hypertask_store();
    store.assign_session_workspace(chat, "ws-hypertask-1");
    let first = export_sidebar_metadata(&store, &[], &Default::default(), 100);
    assert_eq!(clock(&first), Some(100));

    let meta = store.session_meta.get_mut(chat).unwrap();
    meta.pinned = true;
    meta.muted = true;
    meta.hibernated_indefinitely = true;
    meta.last_used_ms = 200;
    let visited = export_sidebar_metadata(&store, &[], &first, 200);
    assert_eq!(visited.session_meta[chat].updated_at_ms, 200);
    assert_eq!(clock(&visited), Some(100));

    assert!(store.assign_session_group(chat, Some("grp-2")));
    let grouped = export_sidebar_metadata(&store, &[], &visited, 300);
    assert_eq!(clock(&grouped), Some(300));
    store.assign_session_workspace(chat, "ws-other");
    // A clock that ran backwards still records the move after the previous one.
    let moved = export_sidebar_metadata(&store, &[], &grouped, 50);
    assert_eq!(clock(&moved), Some(301));

    apply_sidebar_state(&moved, &mut store, &mut Vec::new()).unwrap();
    assert_eq!(export_sidebar_metadata(&store, &[], &moved, 900), moved);
}

#[test]
fn session_meta_merge_is_a_lattice_across_workspace_clock_combinations() {
    let chat = "VPS:claude:chat";
    let mut states = Vec::new();
    for updated_at_ms in [100, 200] {
        for clock in [None, Some(50), Some(100), Some(150)] {
            for (workspace_id, group_id, pinned) in [
                (Some("a"), Some("g"), true),
                (Some("b"), None, false),
                (None, None, true),
            ] {
                states.push(meta_state(vec![meta_entity(
                    chat,
                    updated_at_ms,
                    SessionMeta {
                        workspace_id: workspace_id.map(str::to_string),
                        group_id: group_id.map(str::to_string),
                        workspace_updated_at_ms: clock,
                        pinned,
                        last_used_ms: updated_at_ms,
                        frequent_visits_ms: vec![updated_at_ms],
                        ..Default::default()
                    },
                )]));
            }
        }
    }
    for a in &states {
        assert_eq!(&merge_sidebar_state(a, a), a);
        for b in &states {
            let ab = merge_sidebar_state(a, b);
            assert_eq!(ab, merge_sidebar_state(b, a));
            assert_eq!(ab, merge_sidebar_state(&ab, b));
            for c in &states {
                assert_eq!(
                    merge_sidebar_state(&ab, c),
                    merge_sidebar_state(a, &merge_sidebar_state(b, c))
                );
            }
        }
    }
}

#[test]
fn snapshots_without_a_workspace_clock_stay_readable_and_unchanged() {
    let value: SessionMeta = serde_json::from_str(r#"{"workspace_id":"a"}"#).unwrap();
    assert_eq!(value.workspace_id.as_deref(), Some("a"));
    assert_eq!(value.workspace_updated_at_ms, None);
    let json = serde_json::to_string(&value).unwrap();
    assert!(!json.contains("workspace_updated_at_ms"));

    let state = meta_state(vec![meta_entity("VPS:claude:a", 100, value)]);
    assert!(state.without_workspace_clocks().is_none());
    let mut store = WorkspaceStore::new();
    let mut previous = export_sidebar_metadata(&store, &[], &Default::default(), 100);
    previous.session_meta = state.session_meta;
    apply_sidebar_state(&previous, &mut store, &mut Vec::new()).unwrap();
    assert_eq!(export_sidebar_metadata(&store, &[], &previous, 900), previous);
}

#[test]
fn empty_baseline_ignores_only_the_schema_version() {
    let mut state = SyncedSidebarState::default();
    assert!(state.is_empty());
    state.schema_version = 2;
    assert!(state.is_empty());
    state.favicon_hashes.insert("a.png".into(), "a".repeat(64));
    assert!(!state.is_empty());
    assert!(
        !export_sidebar_metadata(&WorkspaceStore::new(), &[], &Default::default(), 1).is_empty()
    );
}

#[test]
fn reconcile_heals_chats_whose_section_belongs_to_another_workspace() {
    let mut store = hypertask_store();
    store.groups.push(SessionGroup {
        workspace_id: "general".into(),
        ..group("grp-general")
    });
    for (key, workspace_id, group_id) in [
        ("corrupt", Some("general"), "grp-2"),
        ("unassigned", None, "grp-2"),
        ("mismatched", Some("ws-other"), "grp-2"),
        ("valid", Some("ws-hypertask-1"), "grp-2"),
        ("general-section", None, "grp-general"),
    ] {
        store.session_meta.insert(
            key.into(),
            SessionMeta {
                workspace_id: workspace_id.map(str::to_string),
                group_id: Some(group_id.into()),
                ..Default::default()
            },
        );
    }
    let corrupt = store.clone();
    let expected = [
        ("corrupt", Some("ws-hypertask-1"), Some("grp-2")),
        ("unassigned", Some("ws-hypertask-1"), Some("grp-2")),
        ("mismatched", Some("ws-other"), None),
        ("valid", Some("ws-hypertask-1"), Some("grp-2")),
        ("general-section", None, Some("grp-general")),
    ];
    let check = |store: &WorkspaceStore| {
        for (key, workspace_id, group_id) in expected {
            let meta = &store.session_meta[key];
            assert_eq!(meta.workspace_id.as_deref(), workspace_id, "{key}");
            assert_eq!(meta.group_id.as_deref(), group_id, "{key}");
        }
    };
    let state = export_sidebar_metadata(&store, &[], &Default::default(), 100);
    assert!(reconcile_synced_workspaces(&state, &mut store));
    check(&store);
    assert!(!reconcile_synced_workspaces(&state, &mut store));
    // The repair is a real move, so it beats the corrupted copy on every other device.
    let healed = export_sidebar_metadata(&store, &[], &state, 200);
    let merged = merge_sidebar_state(&state, &healed);
    assert_eq!(merged.session_meta["corrupt"], healed.session_meta["corrupt"]);

    let dir = TestDir::new();
    let path = dir.0.join("workspaces.json");
    corrupt.save_to(&path).unwrap();
    check(&WorkspaceStore::load_from(&path).unwrap());
}

#[test]
fn manual_move_to_general_sticks_through_sync_and_repair() {
    let chat = "VPS:claude:chat";
    let mut store = hypertask_store();
    store.assign_session_workspace(chat, "ws-hypertask-1");
    assert!(store.assign_session_group(chat, Some("grp-2")));
    let baseline = export_sidebar_metadata(&store, &[], &Default::default(), 100);
    let mut other = store.clone();

    store.assign_session_workspace(chat, "general");
    let moved = export_sidebar_metadata(&store, &[], &baseline, 200);
    other.record_session_view(chat, 300);
    let visited = export_sidebar_metadata(&other, &[], &baseline, 300);
    let merged = merge_sidebar_state(&visited, &moved);
    for device in [&mut store, &mut other] {
        apply_sidebar_state(&merged, device, &mut Vec::new()).unwrap();
        assert!(!reconcile_synced_workspaces(&merged, device));
        let meta = &device.session_meta[chat];
        assert_eq!(meta.workspace_id.as_deref(), Some("general"));
        assert_eq!(meta.group_id, None);
        assert_eq!(meta.last_used_ms, 300);
    }
}

#[test]
fn a_seeded_read_boundary_never_outvotes_another_devices_visit() {
    let key = "VPS:claude:chat";
    let session = multibot_proto::SessionSummary {
        id: "chat".into(),
        updated_at_ms: 200,
        last_assistant_id: Some("message-2".into()),
        last_assistant_ms: Some(200),
        needs_attention: true,
        ..Default::default()
    };
    let visit = UnreadBoundary {
        last_read_assistant_id: Some("message-1".into()),
        last_read_ms: 100,
        manual_unread: Some(false),
    };
    let mut visited = fixture();
    visited.unread_boundaries.insert(key.into(), visit.clone());
    let remote = export_sidebar_metadata(&visited, &[], &Default::default(), 100);

    let mut seeded = fixture();
    assert!(seeded.seed_unseen_session_read_if_missing(key, &session));
    let local = export_sidebar_metadata(&seeded, &[], &Default::default(), 900);
    assert!(!local.unread_boundaries.contains_key(key));

    let merged = merge_sidebar_state(&local, &remote);
    apply_sidebar_state(&merged, &mut seeded, &mut Vec::new()).unwrap();
    assert_eq!(seeded.unread_boundaries[key], visit);
    assert!(seeded.is_session_unread(key, &session));
}

#[test]
fn pins_in_all_never_leave_the_device_and_survive_a_remote_edit() {
    use crate::workspaces::PinScope;
    let key = "VPS:claude:chat";
    let mut store = fixture();
    store.toggle_pin(key, PinScope::Workspace);
    let baseline = export_sidebar_metadata(&store, &[], &Default::default(), 100);

    store.toggle_pin(key, PinScope::All);
    let exported = export_sidebar_metadata(&store, &[], &baseline, 200);
    assert_eq!(exported, baseline);
    let json = serde_json::to_string(&exported).unwrap();
    assert!(!json.contains("all_pinned") && !json.contains("all_manual_order"));

    let mut other = fixture();
    apply_sidebar_state(&baseline, &mut other, &mut Vec::new()).unwrap();
    other.toggle_pin(key, PinScope::Workspace);
    let remote = export_sidebar_metadata(&other, &[], &baseline, 300);
    let merged = merge_sidebar_state(&exported, &remote);
    apply_sidebar_state(&merged, &mut store, &mut Vec::new()).unwrap();
    assert!(!store.is_pinned(key, PinScope::Workspace));
    assert!(store.is_pinned(key, PinScope::All));
    assert_eq!(store.session_meta[key].all_manual_order, Some(0));
}
