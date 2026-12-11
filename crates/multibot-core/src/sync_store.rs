//! Per-entity sidebar snapshots, separate from local settings and workspace persistence.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::favicons::{list_favicon_hashes, valid_favicon_basename};
use crate::settings::SshHostConfig;
use crate::workspaces::{
    ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, FREQUENT_MAX_VISITS, InboxSplitSettings,
    STARRED_WORKSPACE_ID, SessionGroup, SessionMeta, UnreadBoundary, WaitingEntry, Workspace,
    WorkspaceStore,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncEntity<T> {
    pub id: String,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
    pub value: Option<T>,
}

impl<T> SyncEntity<T> {
    pub fn effective_timestamp_ms(&self) -> i64 {
        self.updated_at_ms.max(self.deleted_at_ms.unwrap_or(0))
    }
}

/// Connection metadata only. Authentication remains on each device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncedHost {
    pub label: String,
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub auto_deploy: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidebarSectionCollapse {
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub recents: bool,
    #[serde(default)]
    pub rooms: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncedSidebarState {
    pub schema_version: u32,
    pub hosts: BTreeMap<String, SyncEntity<SyncedHost>>,
    pub workspaces: BTreeMap<String, SyncEntity<Workspace>>,
    pub groups: BTreeMap<String, SyncEntity<SessionGroup>>,
    pub session_meta: BTreeMap<String, SyncEntity<SessionMeta>>,
    pub favorites: BTreeMap<String, SyncEntity<bool>>,
    pub inbox_splits: Option<SyncEntity<InboxSplitSettings>>,
    #[serde(default)]
    pub section_collapse: Option<SyncEntity<SidebarSectionCollapse>>,
    #[serde(default)]
    pub unread_boundaries: BTreeMap<String, SyncEntity<UnreadBoundary>>,
    #[serde(default)]
    pub waiting_sessions: BTreeMap<String, SyncEntity<WaitingEntry>>,
    #[serde(default)]
    pub inbox_excluded: BTreeMap<String, SyncEntity<bool>>,
    pub favicon_hashes: BTreeMap<String, String>,
}

impl Default for SyncedSidebarState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            hosts: BTreeMap::new(),
            workspaces: BTreeMap::new(),
            groups: BTreeMap::new(),
            session_meta: BTreeMap::new(),
            favorites: BTreeMap::new(),
            inbox_splits: None,
            section_collapse: None,
            unread_boundaries: BTreeMap::new(),
            waiting_sessions: BTreeMap::new(),
            inbox_excluded: BTreeMap::new(),
            favicon_hashes: BTreeMap::new(),
        }
    }
}

fn merge_entity<T: Clone + Serialize>(
    local: &SyncEntity<T>,
    remote: &SyncEntity<T>,
) -> SyncEntity<T> {
    let local_order = (
        local.effective_timestamp_ms(),
        local.deleted_at_ms.is_some(),
    );
    let remote_order = (
        remote.effective_timestamp_ms(),
        remote.deleted_at_ms.is_some(),
    );
    let remote_wins = match remote_order.cmp(&local_order) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        // These payloads contain only JSON-safe scalars, vectors, and structs.
        // A canonical value tie-break makes equal-clock merges converge in either direction.
        std::cmp::Ordering::Equal => {
            serde_json::to_vec(remote).expect("serializable sidebar entity")
                > serde_json::to_vec(local).expect("serializable sidebar entity")
        }
    };
    if remote_wins { remote } else { local }.clone()
}

fn merge_entities<T: Clone + Serialize>(
    local: &BTreeMap<String, SyncEntity<T>>,
    remote: &BTreeMap<String, SyncEntity<T>>,
) -> BTreeMap<String, SyncEntity<T>> {
    let mut merged = local.clone();
    for (id, remote_entity) in remote {
        let entity = match local.get(id) {
            Some(local_entity) => merge_entity(local_entity, remote_entity),
            None => remote_entity.clone(),
        };
        merged.insert(id.clone(), entity);
    }
    merged
}

/// Newest `FREQUENT_MAX_VISITS` distinct visit stamps from both devices.
fn merge_visit_timestamps(local: &[i64], remote: &[i64]) -> Vec<i64> {
    let mut merged: Vec<i64> = local.iter().chain(remote).copied().collect();
    merged.sort_unstable();
    merged.dedup();
    if merged.len() > FREQUENT_MAX_VISITS {
        let drop_count = merged.len() - FREQUENT_MAX_VISITS;
        merged.drain(..drop_count);
    }
    merged
}

/// Merges `session_meta` without letting a device that only pinned or moved a chat erase
/// another device's newer human activity.
///
/// Configuration fields (`workspace_id`, `pinned`, `group_id`, `muted`, ...) keep whole-struct
/// last-write-wins. Activity fields are monotonic instead: `last_input_ms` and `last_used_ms`
/// take the maximum, and `frequent_visits_ms` unions both sides. The result stays commutative,
/// associative and idempotent, because each field is merged with a symmetric operator and the
/// LWW winner already breaks clock ties by canonical JSON.
fn merge_session_meta_entities(
    local: &BTreeMap<String, SyncEntity<SessionMeta>>,
    remote: &BTreeMap<String, SyncEntity<SessionMeta>>,
) -> BTreeMap<String, SyncEntity<SessionMeta>> {
    let mut merged = local.clone();
    for (id, remote_entity) in remote {
        let Some(local_entity) = local.get(id) else {
            merged.insert(id.clone(), remote_entity.clone());
            continue;
        };
        let mut winner = merge_entity(local_entity, remote_entity);
        if winner.deleted_at_ms.is_none()
            && let (Some(local_value), Some(remote_value)) =
                (local_entity.value.as_ref(), remote_entity.value.as_ref())
            && let Some(value) = winner.value.as_mut()
        {
            value.last_input_ms = [local_value.last_input_ms, remote_value.last_input_ms]
                .into_iter()
                .flatten()
                .max();
            value.last_used_ms = local_value.last_used_ms.max(remote_value.last_used_ms);
            value.frequent_visits_ms = merge_visit_timestamps(
                &local_value.frequent_visits_ms,
                &remote_value.frequent_visits_ms,
            );
        }
        merged.insert(id.clone(), winner);
    }
    merged
}

/// Merge each item independently. Equal-clock deletes win; other ties use canonical JSON order.
/// Favicon names are immutable content addresses; conflicting manifests use lexical hash order.
pub fn merge_sidebar_state(
    local: &SyncedSidebarState,
    remote: &SyncedSidebarState,
) -> SyncedSidebarState {
    let mut favicon_hashes = local.favicon_hashes.clone();
    for (name, hash) in &remote.favicon_hashes {
        let winner = favicon_hashes.entry(name.clone()).or_insert(hash.clone());
        if hash.as_str() > winner.as_str() {
            *winner = hash.clone();
        }
    }
    SyncedSidebarState {
        schema_version: local.schema_version.max(remote.schema_version),
        hosts: merge_entities(&local.hosts, &remote.hosts),
        workspaces: merge_entities(&local.workspaces, &remote.workspaces),
        groups: merge_entities(&local.groups, &remote.groups),
        session_meta: merge_session_meta_entities(&local.session_meta, &remote.session_meta),
        favorites: merge_entities(&local.favorites, &remote.favorites),
        inbox_splits: match (&local.inbox_splits, &remote.inbox_splits) {
            (Some(local), Some(remote)) => Some(merge_entity(local, remote)),
            (local, remote) => local.as_ref().or(remote.as_ref()).cloned(),
        },
        section_collapse: match (&local.section_collapse, &remote.section_collapse) {
            (Some(local), Some(remote)) => Some(merge_entity(local, remote)),
            (local, remote) => local.as_ref().or(remote.as_ref()).cloned(),
        },
        unread_boundaries: merge_entities(&local.unread_boundaries, &remote.unread_boundaries),
        waiting_sessions: merge_entities(&local.waiting_sessions, &remote.waiting_sessions),
        inbox_excluded: merge_entities(&local.inbox_excluded, &remote.inbox_excluded),
        favicon_hashes,
    }
}

fn export_entities<T: Clone + PartialEq>(
    values: BTreeMap<String, T>,
    previous: &BTreeMap<String, SyncEntity<T>>,
    now_ms: i64,
) -> BTreeMap<String, SyncEntity<T>> {
    let mut entities = previous.clone();
    for (id, old) in &mut entities {
        if !values.contains_key(id) && old.deleted_at_ms.is_none() {
            old.deleted_at_ms = Some(now_ms.max(old.effective_timestamp_ms().saturating_add(1)));
            old.value = None;
        }
    }
    for (id, value) in values {
        let old = previous.get(&id);
        if old.is_some_and(|old| old.deleted_at_ms.is_none() && old.value.as_ref() == Some(&value))
        {
            continue;
        }
        let updated_at_ms = old.map_or(now_ms, |old| {
            now_ms.max(old.effective_timestamp_ms().saturating_add(1))
        });
        entities.insert(
            id.clone(),
            SyncEntity {
                id,
                updated_at_ms,
                deleted_at_ms: None,
                value: Some(value),
            },
        );
    }
    entities
}

/// Export changes against the last snapshot applied on THIS device (empty for first export).
/// Keep that baseline, including tombstones, separately from workspaces.json/settings.json.
/// Unchanged items keep their clocks; missing previously-live items become tombstones.
/// Icon bytes are transferred separately, verified against the returned SHA-256 manifest.
pub fn export_sidebar_state(
    store: &WorkspaceStore,
    hosts: &[SshHostConfig],
    favicons_dir: &Path,
    previous: &SyncedSidebarState,
    now_ms: i64,
) -> SyncedSidebarState {
    let mut state = export_sidebar_metadata(store, hosts, previous, now_ms);
    state
        .favicon_hashes
        .extend(list_favicon_hashes(favicons_dir));
    state
}

/// Export only sidebar metadata, without disk I/O. Retains the known icon manifest.
/// Used by the desktop to clock edits immediately, even during an in-flight request.
pub fn export_sidebar_metadata(
    store: &WorkspaceStore,
    hosts: &[SshHostConfig],
    previous: &SyncedSidebarState,
    now_ms: i64,
) -> SyncedSidebarState {
    let hosts = hosts
        .iter()
        .map(|host| {
            // SshHostConfig has no deploy preference yet; preserve the synced preference.
            let auto_deploy = previous
                .hosts
                .get(&host.name)
                .and_then(|entity| entity.value.as_ref())
                .is_none_or(|host| host.auto_deploy);
            (
                host.name.clone(),
                SyncedHost {
                    label: host.name.clone(),
                    hostname: host.hostname.clone(),
                    user: host.user.clone(),
                    port: host.port,
                    auto_deploy,
                },
            )
        })
        .collect();
    let inbox = export_entities(
        BTreeMap::from([("inbox_splits".to_string(), store.inbox_settings.clone())]),
        &previous
            .inbox_splits
            .iter()
            .map(|entity| (entity.id.clone(), entity.clone()))
            .collect(),
        now_ms,
    );
    SyncedSidebarState {
        schema_version: 1,
        hosts: export_entities(hosts, &previous.hosts, now_ms),
        workspaces: export_entities(
            store
                .workspaces
                .iter()
                .map(|w| (w.id.clone(), w.clone()))
                .collect(),
            &previous.workspaces,
            now_ms,
        ),
        groups: export_entities(
            store
                .groups
                .iter()
                .map(|g| (g.id.clone(), g.clone()))
                .collect(),
            &previous.groups,
            now_ms,
        ),
        session_meta: export_entities(
            store
                .session_meta
                .iter()
                .map(|(id, m)| (id.clone(), m.clone()))
                .collect(),
            &previous.session_meta,
            now_ms,
        ),
        favorites: export_entities(
            store
                .favorites
                .iter()
                .map(|id| (id.clone(), true))
                .collect(),
            &previous.favorites,
            now_ms,
        ),
        inbox_splits: inbox.get("inbox_splits").cloned(),
        section_collapse: export_entities(
            BTreeMap::from([(
                "section_collapse".to_string(),
                SidebarSectionCollapse {
                    pinned: store.pinned_section_collapsed,
                    recents: store.recents_section_collapsed,
                    rooms: store.rooms_section_collapsed,
                },
            )]),
            &previous
                .section_collapse
                .iter()
                .map(|entity| (entity.id.clone(), entity.clone()))
                .collect(),
            now_ms,
        )
        .remove("section_collapse"),
        unread_boundaries: export_entities(
            store
                .unread_boundaries
                .iter()
                .map(|(id, boundary)| (id.clone(), boundary.clone()))
                .collect(),
            &previous.unread_boundaries,
            now_ms,
        ),
        waiting_sessions: export_entities(
            store
                .waiting_sessions
                .iter()
                .map(|(id, entry)| (id.clone(), entry.clone()))
                .collect(),
            &previous.waiting_sessions,
            now_ms,
        ),
        inbox_excluded: export_entities(
            store
                .inbox_excluded
                .iter()
                .map(|id| (id.clone(), true))
                .collect(),
            &previous.inbox_excluded,
            now_ms,
        ),
        favicon_hashes: previous.favicon_hashes.clone(),
    }
}

fn validate_entities<T>(entities: &BTreeMap<String, SyncEntity<T>>) -> Result<()> {
    for (id, entity) in entities {
        ensure!(id == &entity.id, "sync entity ID does not match map key");
        ensure!(
            entity.deleted_at_ms.is_some() || entity.value.is_some(),
            "live sync entity has no value"
        );
    }
    Ok(())
}

/// Apply only synced fields in memory. Call the existing persistence APIs to save.
/// Local-only history, titles, reactions, and SSH authentication are not synchronized.
/// An absent key is not a deletion; only an explicit tombstone removes an item.
pub fn apply_sidebar_state(
    state: &SyncedSidebarState,
    store: &mut WorkspaceStore,
    hosts: &mut Vec<SshHostConfig>,
) -> Result<()> {
    ensure!(state.schema_version == 1, "unsupported sidebar sync schema");
    validate_entities(&state.hosts)?;
    validate_entities(&state.workspaces)?;
    validate_entities(&state.groups)?;
    validate_entities(&state.session_meta)?;
    validate_entities(&state.favorites)?;
    validate_entities(&state.unread_boundaries)?;
    validate_entities(&state.waiting_sessions)?;
    validate_entities(&state.inbox_excluded)?;
    if let Some(entity) = &state.section_collapse {
        ensure!(
            entity.id == "section_collapse",
            "invalid section collapse ID"
        );
        ensure!(
            entity.deleted_at_ms.is_some() || entity.value.is_some(),
            "live section collapse has no value"
        );
    }
    for (id, entity) in &state.hosts {
        if let Some(value) = &entity.value {
            ensure!(id == &value.label, "host label does not match sync ID");
        }
    }
    for (id, entity) in &state.workspaces {
        if let Some(value) = &entity.value {
            ensure!(id == &value.id, "workspace ID does not match sync ID");
        }
    }
    for (id, entity) in &state.groups {
        if let Some(value) = &entity.value {
            ensure!(id == &value.id, "group ID does not match sync ID");
        }
    }
    if let Some(entity) = &state.inbox_splits {
        ensure!(entity.id == "inbox_splits", "invalid inbox settings ID");
        ensure!(
            entity.deleted_at_ms.is_some() || entity.value.is_some(),
            "live inbox settings have no value"
        );
    }
    for (name, hash) in &state.favicon_hashes {
        ensure!(
            valid_favicon_basename(name)
                && hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid favicon hash manifest"
        );
    }

    for (id, entity) in &state.workspaces {
        store.workspaces.retain(|workspace| &workspace.id != id);
        if entity.deleted_at_ms.is_none() {
            store.workspaces.extend(entity.value.clone());
        }
    }
    store
        .workspaces
        .sort_by(|a, b| (a.position, &a.id).cmp(&(b.position, &b.id)));
    for (id, entity) in &state.groups {
        store.groups.retain(|group| &group.id != id);
        if entity.deleted_at_ms.is_none() {
            store.groups.extend(entity.value.clone());
        }
    }
    store
        .groups
        .sort_by(|a, b| (a.position, &a.id).cmp(&(b.position, &b.id)));
    for (id, entity) in &state.session_meta {
        store.session_meta.remove(id);
        if entity.deleted_at_ms.is_none() {
            store
                .session_meta
                .extend(entity.value.clone().map(|value| (id.clone(), value)));
        }
    }
    for (id, entity) in &state.favorites {
        if entity.deleted_at_ms.is_none() && entity.value == Some(true) {
            store.favorites.insert(id.clone());
        } else {
            store.favorites.remove(id);
        }
    }
    if let Some(entity) = &state.section_collapse {
        let collapse = if entity.deleted_at_ms.is_some() {
            SidebarSectionCollapse::default()
        } else {
            entity.value.clone().unwrap_or_default()
        };
        store.pinned_section_collapsed = collapse.pinned;
        store.recents_section_collapsed = collapse.recents;
        store.rooms_section_collapsed = collapse.rooms;
    }
    for (id, entity) in &state.unread_boundaries {
        store.unread_boundaries.remove(id);
        if entity.deleted_at_ms.is_none() {
            store
                .unread_boundaries
                .extend(entity.value.clone().map(|value| (id.clone(), value)));
        }
    }
    for (id, entity) in &state.waiting_sessions {
        store.waiting_sessions.remove(id);
        if entity.deleted_at_ms.is_none() {
            store
                .waiting_sessions
                .extend(entity.value.clone().map(|value| (id.clone(), value)));
        }
    }
    for (id, entity) in &state.inbox_excluded {
        if entity.deleted_at_ms.is_none() && entity.value == Some(true) {
            store.inbox_excluded.insert(id.clone());
        } else {
            store.inbox_excluded.remove(id);
        }
    }
    if let Some(entity) = &state.inbox_splits {
        store.inbox_settings = if entity.deleted_at_ms.is_some() {
            InboxSplitSettings::default()
        } else {
            entity.value.clone().unwrap_or_default()
        };
    }
    for (id, entity) in &state.hosts {
        let old = hosts.iter().find(|host| &host.name == id);
        let value = entity
            .value
            .as_ref()
            .filter(|_| entity.deleted_at_ms.is_none());
        let next = value.map(|value| SshHostConfig {
            name: value.label.clone(),
            hostname: value.hostname.clone(),
            user: value.user.clone(),
            port: value.port,
            // Never send a device's key to a newly changed endpoint.
            identity_file: old
                .filter(|old| {
                    old.hostname == value.hostname
                        && old.user == value.user
                        && old.port == value.port
                })
                .and_then(|old| old.identity_file.clone()),
        });
        if let Some(index) = hosts.iter().position(|host| &host.name == id) {
            if let Some(next) = next {
                hosts[index] = next;
            } else {
                hosts.remove(index);
            }
        } else if let Some(next) = next {
            hosts.push(next);
        }
    }
    Ok(())
}

fn is_synced_real_workspace_id(id: &str) -> bool {
    id != DEFAULT_WORKSPACE_ID && id != ALL_WORKSPACES_ID && id != STARRED_WORKSPACE_ID
}

/// Case-insensitive identity of a workspace name, or `None` when the name is blank.
fn synced_workspace_name_key(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Reconciles multi-device workspace identity drift after [`apply_sidebar_state`].
///
/// Consolidates live real workspaces sharing the same case-insensitive name into one
/// deterministic survivor, migrating sessions, groups, folders, browser-profile flags, and
/// inbox `split_order` entries without losing data.
///
/// Tombstones only ever delete their own exact ID, in [`apply_sidebar_state`] and here. This
/// pass never matches a tombstone ID against a live workspace name, so the tombstone that
/// tombstones a dedup loser can never delete the workspace that just survived the merge.
///
/// Returns `true` when `store` was modified (the caller should re-export metadata so the
/// merged loser IDs are tombstoned and propagated to every device).
pub fn reconcile_synced_workspaces(
    state: &SyncedSidebarState,
    store: &mut WorkspaceStore,
) -> bool {
    let mut changed = false;
    let clock = |id: &str| {
        state
            .workspaces
            .get(id)
            .map(|entity| entity.updated_at_ms)
            .unwrap_or(0)
    };

    // Step 1: same-name duplicates created when two devices picked different IDs.
    let mut by_name: BTreeMap<String, Vec<Workspace>> = BTreeMap::new();
    for workspace in store
        .workspaces
        .iter()
        .filter(|workspace| is_synced_real_workspace_id(&workspace.id))
    {
        if let Some(key) = synced_workspace_name_key(&workspace.name) {
            by_name.entry(key).or_default().push(workspace.clone());
        }
    }
    for mut duplicates in by_name.into_values() {
        if duplicates.len() < 2 {
            continue;
        }
        let session_count = |id: &str| {
            store
                .session_meta
                .values()
                .filter(|meta| meta.workspace_id.as_deref() == Some(id))
                .count()
        };
        // Best first: live beats archived, then most sessions, then newest clock, then ID.
        duplicates.sort_by(|a, b| {
            a.archived
                .cmp(&b.archived)
                .then_with(|| session_count(&b.id).cmp(&session_count(&a.id)))
                .then_with(|| clock(&b.id).cmp(&clock(&a.id)))
                .then_with(|| a.id.cmp(&b.id))
        });
        let survivor_id = duplicates.remove(0).id;
        let Some(survivor_index) = store
            .workspaces
            .iter()
            .position(|workspace| workspace.id == survivor_id)
        else {
            continue;
        };
        duplicates.sort_by(|a, b| a.id.cmp(&b.id));
        for loser in &duplicates {
            for meta in store.session_meta.values_mut() {
                if meta.workspace_id.as_deref() == Some(loser.id.as_str()) {
                    meta.workspace_id = Some(survivor_id.clone());
                }
            }
            for group in &mut store.groups {
                if group.workspace_id == loser.id {
                    group.workspace_id = survivor_id.clone();
                }
            }
            for entry in &mut store.inbox_settings.split_order {
                if entry == &loser.id {
                    *entry = survivor_id.clone();
                }
            }
            let (loser_color, loser_favicon, loser_last_active, loser_folders) = (
                loser.color.clone(),
                loser.favicon.clone(),
                loser.last_active_session.clone(),
                loser.folders.clone(),
            );
            let (loser_own_profile, loser_own_profile_overridden) =
                (loser.own_browser_profile, loser.own_browser_profile_overridden);
            let survivor = &mut store.workspaces[survivor_index];
            if survivor.color.is_none() {
                survivor.color = loser_color;
            }
            if survivor.favicon.is_none() {
                survivor.favicon = loser_favicon;
            }
            if survivor.last_active_session.is_none() {
                survivor.last_active_session = loser_last_active;
            }
            for folder in loser_folders {
                if !survivor.folders.contains(&folder) {
                    survivor.folders.push(folder);
                }
            }
            if !survivor.own_browser_profile_overridden && loser_own_profile_overridden {
                survivor.own_browser_profile = loser_own_profile;
                survivor.own_browser_profile_overridden = true;
            } else {
                survivor.own_browser_profile |= loser_own_profile;
            }
        }
        let mut seen = std::collections::HashSet::new();
        store
            .inbox_settings
            .split_order
            .retain(|entry| seen.insert(entry.clone()));
        store
            .workspaces
            .retain(|workspace| !duplicates.iter().any(|loser| loser.id == workspace.id));
        changed = true;
    }

    if changed {
        store.normalize_workspace_positions();
    }
    changed
}

/// Normalized `(hostname, user, port)` endpoint, or `None` when the entry is not addressable.
fn synced_host_endpoint_key(host: &SshHostConfig) -> Option<(String, String, u16)> {
    let hostname = host.hostname.trim().to_ascii_lowercase();
    let user = host.user.trim().to_owned();
    if hostname.is_empty() || user.is_empty() {
        return None;
    }
    Some((hostname, user, host.port))
}

fn synced_host_identity_file(host: &SshHostConfig) -> Option<&str> {
    host.identity_file
        .as_deref()
        .map(str::trim)
        .filter(|identity| !identity.is_empty())
}

/// Deduplicates synced hosts that point to the exact same normalized SSH endpoint
/// `(hostname.trim().to_ascii_lowercase(), user.trim(), port)`.
///
/// For each endpoint with two or more entries the newest label survives, because that is the
/// label the other devices already show, and any non-empty `identity_file` from a dropped
/// entry is carried onto the survivor so local SSH login keeps working. Different users on
/// the same server, and different ports, stay separate hosts.
///
/// Returns `true` when `hosts` changed, so the caller re-exports metadata and the dropped
/// labels are tombstoned on every device.
pub fn reconcile_synced_hosts(
    state: &SyncedSidebarState,
    hosts: &mut Vec<SshHostConfig>,
) -> bool {
    let clock = |name: &str| {
        state
            .hosts
            .get(name)
            .map(|entity| entity.updated_at_ms)
            .unwrap_or(0)
    };

    let mut by_endpoint: BTreeMap<(String, String, u16), Vec<usize>> = BTreeMap::new();
    for (index, host) in hosts.iter().enumerate() {
        if let Some(endpoint) = synced_host_endpoint_key(host) {
            by_endpoint.entry(endpoint).or_default().push(index);
        }
    }

    let mut dropped: Vec<usize> = Vec::new();
    for mut indices in by_endpoint.into_values() {
        if indices.len() < 2 {
            continue;
        }
        indices.sort_by(|&a, &b| {
            clock(&hosts[b].name)
                .cmp(&clock(&hosts[a].name))
                .then_with(|| hosts[a].name.cmp(&hosts[b].name))
                .then_with(|| a.cmp(&b))
        });
        let survivor = indices.remove(0);
        indices.sort_by(|&a, &b| hosts[a].name.cmp(&hosts[b].name).then_with(|| a.cmp(&b)));
        if synced_host_identity_file(&hosts[survivor]).is_none() {
            let adopted = indices
                .iter()
                .find_map(|&index| synced_host_identity_file(&hosts[index]))
                .map(str::to_owned);
            if let Some(adopted) = adopted {
                hosts[survivor].identity_file = Some(adopted);
            }
        }
        dropped.extend(indices);
    }

    if dropped.is_empty() {
        return false;
    }
    let mut kept: Vec<SshHostConfig> = Vec::with_capacity(hosts.len() - dropped.len());
    for (index, host) in hosts.drain(..).enumerate() {
        if !dropped.contains(&index) {
            kept.push(host);
        }
    }
    *hosts = kept;
    true
}

#[cfg(test)]
#[path = "sync_store_tests.rs"]
mod tests;
