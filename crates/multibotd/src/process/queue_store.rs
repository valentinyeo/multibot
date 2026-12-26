//! Durable per-session prompt queues under `~/.multibot/queues/<session_id>.json`.
//!
//! A queued prompt used to live only in daemon memory, so an upgrade or restart while an
//! Antigravity turn was open dropped it. The file is written on every enqueue, dequeue and
//! cancel, and removed once the queue is empty.

use super::harness_rename::is_safe_session_id;
use super::*;
use crate::providers::{with_file_lock, write_json_atomic};
use std::fs;

const QUEUES_DIR: &str = ".multibot/queues";
const QUEUE_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct PersistedQueue {
    #[serde(default = "queue_format_version")]
    version: u32,
    session_id: String,
    #[serde(default)]
    prompts: VecDeque<QueuedPrompt>,
}

fn queue_format_version() -> u32 {
    QUEUE_FORMAT_VERSION
}

fn queues_dir(home: &Path) -> PathBuf {
    home.join(QUEUES_DIR)
}

/// Only plain ids become file names, so a session id can never escape the queues directory.
fn queue_path(home: &Path, session_id: &str) -> Option<PathBuf> {
    is_safe_session_id(session_id).then(|| queues_dir(home).join(format!("{session_id}.json")))
}

/// Writes `queue` to disk, or deletes the file when the queue has nothing left.
pub(super) fn save(home: &Path, session_id: &str, queue: &VecDeque<QueuedPrompt>) -> Result<()> {
    let Some(path) = queue_path(home, session_id) else {
        anyhow::ensure!(queue.is_empty(), "session id cannot name a queue file");
        return Ok(());
    };
    with_file_lock(&path, || {
        if queue.is_empty() {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
            return Ok(());
        }
        write_json_atomic(
            &path,
            &PersistedQueue {
                version: QUEUE_FORMAT_VERSION,
                session_id: session_id.to_string(),
                prompts: queue.clone(),
            },
        )
    })
}

/// Reads every persisted non-empty queue, skipping files that are malformed or unsafe.
pub(super) fn load_all(home: &Path) -> HashMap<String, VecDeque<QueuedPrompt>> {
    let mut queues = HashMap::new();
    let Ok(entries) = fs::read_dir(queues_dir(home)) else {
        return queues;
    };
    let archive = ArchiveStore::load(home);
    let metadata = MetadataStore::load(home);
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(session_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !is_safe_session_id(session_id) {
            continue;
        }
        if archive.is_archived(session_id)
            || metadata.get(session_id).and_then(|m| m.archived) == Some(true)
        {
            if let Err(err) = save(home, session_id, &VecDeque::new()) {
                eprintln!("failed to clear archived prompt queue for {session_id}: {err:#}");
            }
            continue;
        }
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        let Ok(persisted) = serde_json::from_slice::<PersistedQueue>(&raw) else {
            continue;
        };
        if persisted.session_id != session_id || persisted.prompts.is_empty() {
            continue;
        }
        queues.insert(session_id.to_string(), persisted.prompts);
    }
    queues
}
