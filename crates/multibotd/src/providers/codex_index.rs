//! Reads the names Codex itself gives its threads.
//!
//! `codex /rename` appends `{id, thread_name, updated_at}` to `~/.codex/session_index.jsonl`.
//! A chat renamed inside Codex has no other record of that name, so discovery falls back to
//! this file when the transcript's own title hint is empty.

use super::*;

/// The newest `thread_name` Codex recorded per thread id, or `None` when no such file exists.
///
/// Later lines win, because Codex appends a fresh row on every rename.
pub(crate) fn codex_thread_names(index_path: &Path) -> Option<HashMap<String, String>> {
    if !index_path.is_file() {
        return None;
    }
    let mut names: HashMap<String, String> = HashMap::new();
    for line in read_header_lines_bounded(index_path, 2_000) {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = value
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
        else {
            continue;
        };
        if let Some(name) = value
            .get("thread_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            names.insert(id.to_string(), name.to_string());
        }
    }
    (!names.is_empty()).then_some(names)
}
