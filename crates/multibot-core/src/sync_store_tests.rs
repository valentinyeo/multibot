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
