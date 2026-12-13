use anyhow::{Result, ensure};
use multibot_proto::{RoomSummary, SessionSummary};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub const STARTUP_SNAPSHOT_SCHEMA_VERSION: u32 = 1;
pub const MAX_STARTUP_SNAPSHOT_BYTES: u64 = 4 * 1024 * 1024;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedHostSnapshot {
    #[serde(default)]
    pub sessions: Vec<SessionSummary>,
    #[serde(default)]
    pub rooms: Vec<RoomSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupSnapshot {
    pub schema_version: u32,
    #[serde(default)]
    pub hosts: BTreeMap<String, CachedHostSnapshot>,
    #[serde(default)]
    pub last_surface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_room_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_room_id: Option<String>,
}

impl Default for StartupSnapshot {
    fn default() -> Self {
        Self {
            schema_version: STARTUP_SNAPSHOT_SCHEMA_VERSION,
            hosts: BTreeMap::new(),
            last_surface: "chat".into(),
            last_workspace_id: None,
            last_session_key: None,
            last_room_host: None,
            last_room_id: None,
        }
    }
}

impl CachedHostSnapshot {
    pub fn clear_runtime_state(&mut self) {
        for session in &mut self.sessions {
            session.working = false;
            session.subworkers.clear();
            // Board telemetry is live data; a cached snapshot must never show a stale pill.
            session.board_pulse = None;
            session.shell_attached = None;
            session.waiting_for_permission = false;
        }
    }
}

pub fn load_from_path(path: &Path) -> Option<StartupSnapshot> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_STARTUP_SNAPSHOT_BYTES {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_STARTUP_SNAPSHOT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_STARTUP_SNAPSHOT_BYTES {
        return None;
    }
    let mut snapshot: StartupSnapshot = serde_json::from_slice(&bytes).ok()?;
    if snapshot.schema_version != STARTUP_SNAPSHOT_SCHEMA_VERSION {
        return None;
    }
    for host in snapshot.hosts.values_mut() {
        host.clear_runtime_state();
    }
    Some(snapshot)
}

pub fn save_to_path(path: &Path, snapshot: &StartupSnapshot) -> Result<()> {
    let bytes = serde_json::to_vec(snapshot)?;
    ensure!(
        bytes.len() as u64 <= MAX_STARTUP_SNAPSHOT_BYTES,
        "startup snapshot too large"
    );
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = parent.join(format!(".{name}.tmp.{}.{sequence}", std::process::id()));
    let result = (|| -> Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(label: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!(
                "multibot-startup-{label}-{}-{}",
                std::process::id(),
                TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ))
            .join("startup-snapshot.json")
    }

    #[test]
    fn round_trip_and_atomic_replacement() {
        let path = path("round-trip");
        let mut snapshot = StartupSnapshot::default();
        snapshot.hosts.insert(
            "host".into(),
            CachedHostSnapshot {
                sessions: vec![SessionSummary {
                    id: "chat".into(),
                    ..Default::default()
                }],
                rooms: vec![RoomSummary {
                    id: "room".into(),
                    name: "Room".into(),
                    members: vec![],
                    updated_at_ms: 42,
                    last_preview: None,
                    message_count: 0,
                }],
            },
        );
        snapshot.last_session_key = Some("host:claude:chat".into());
        save_to_path(&path, &snapshot).unwrap();
        assert_eq!(load_from_path(&path), Some(snapshot.clone()));
        snapshot.last_surface = "inbox".into();
        save_to_path(&path, &snapshot).unwrap();
        assert_eq!(load_from_path(&path), Some(snapshot));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn missing_directory_corrupt_and_incompatible_are_ignored() {
        let path = path("invalid");
        assert!(load_from_path(&path).is_none());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(load_from_path(path.parent().unwrap()).is_none());
        fs::write(&path, b"not json").unwrap();
        assert!(load_from_path(&path).is_none());
        let snapshot = StartupSnapshot {
            schema_version: 99,
            ..Default::default()
        };
        save_to_path(&path, &snapshot).unwrap();
        assert!(load_from_path(&path).is_none());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn oversized_file_is_ignored_and_save_keeps_previous() {
        let path = path("oversized");
        save_to_path(&path, &StartupSnapshot::default()).unwrap();
        let oversized = StartupSnapshot {
            last_surface: "x".repeat(MAX_STARTUP_SNAPSHOT_BYTES as usize),
            ..Default::default()
        };
        assert!(save_to_path(&path, &oversized).is_err());
        assert_eq!(load_from_path(&path), Some(StartupSnapshot::default()));
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_STARTUP_SNAPSHOT_BYTES + 1)
            .unwrap();
        assert!(load_from_path(&path).is_none());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn cached_sessions_do_not_claim_live_activity() {
        let path = path("runtime");
        let mut snapshot = StartupSnapshot::default();
        snapshot.hosts.insert(
            "host".into(),
            CachedHostSnapshot {
                sessions: vec![SessionSummary {
                    working: true,
                    subworkers: vec![Default::default()],
                    board_pulse: Some(Default::default()),
                    shell_attached: Some(true),
                    waiting_for_permission: true,
                    needs_attention: true,
                    ..Default::default()
                }],
                rooms: vec![],
            },
        );
        save_to_path(&path, &snapshot).unwrap();
        let restored = load_from_path(&path).unwrap();
        let session = &restored.hosts["host"].sessions[0];
        assert!(!session.working);
        assert!(session.subworkers.is_empty());
        assert_eq!(session.board_pulse, None);
        assert_eq!(session.shell_attached, None);
        assert!(!session.waiting_for_permission);
        assert!(session.needs_attention);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
