use super::{
    AgentProvider, HeaderMeta, LineSlice, MAX_DIFF_LINES, MAX_TODOS, MAX_TOOL_DETAIL_CHARS,
    MAX_TOOL_SUMMARY_CHARS, ParsedSlice, TailActivity, append_diff_counts_to_summary,
    build_diff_block, cap_chars, collapse_whitespace, combine_tool_detail,
    compute_unified_diff_lines, extract_image_blocks, extract_text_content, format_tool_summary,
    is_safe_transcript_path, parse_iso_ms, parse_todo_status, populate_last_assistant_fields,
    read_header_lines_bounded, sanitize_todo_content, sha256_hex, strip_base64_in_str,
    strip_system_reminders, system_time_ms, tool_text, truncate_title,
};
use anyhow::Result;
use multibot_proto::{
    AgentKind, ChatMessage, DiffBlock, MessageBlock, MessageRole, TodoItem, TodoStatus, ToolStatus,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub struct AntigravityProvider;

fn native_activity_detail(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return cap_chars(&super::strip_base64_cow(text), MAX_TOOL_DETAIL_CHARS);
    }
    // Serialize into a fixed buffer so a large tool argument cannot allocate a second full copy.
    let mut buffer = [0u8; MAX_TOOL_DETAIL_CHARS];
    let mut writer = std::io::Cursor::new(buffer.as_mut_slice());
    let _ = serde_json::to_writer(&mut writer, value);
    let len = writer.position() as usize;
    cap_chars(
        &super::strip_base64_cow(&String::from_utf8_lossy(&buffer[..len])),
        MAX_TOOL_DETAIL_CHARS,
    )
}

fn native_activity_summary(text: &str) -> String {
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !(line.starts_with('<') && line.ends_with('>')))
        .unwrap_or("Activity");
    cap_chars(&super::strip_base64_cow(first), 100)
}

fn native_tool_summary(name: &str, args: &Value) -> String {
    let parsed = args
        .as_str()
        .filter(|s| s.len() <= MAX_TOOL_DETAIL_CHARS)
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let args = parsed.as_ref().unwrap_or(args);
    let raw = args
        .as_str()
        .filter(|s| !s.trim_start().starts_with(['{', '[']));
    let key = |names: &[&str]| {
        names
            .iter()
            .find_map(|key| args.get(key).and_then(Value::as_str))
            .or(raw)
    };
    let (verb, subject) = match name.to_ascii_lowercase().as_str() {
        "read_file" | "view_file" | "edit_file" | "write_file" | "write_to_file" => {
            let path = key(&["Path", "path", "file_path", "TargetFile"]).unwrap_or("file");
            let verb = if name.starts_with("read") || name.starts_with("view") {
                "Read"
            } else if name.starts_with("edit") {
                "Edited"
            } else {
                "Wrote"
            };
            (verb, super::basename_str(path))
        }
        "run_command" => (
            "Ran",
            key(&["toolSummary", "CommandLine", "command", "cmd"]).unwrap_or("command"),
        ),
        "search_web" | "websearch" => ("Searched web", key(&["query", "Query"]).unwrap_or("query")),
        "invoke_subagent" => (
            "Agent",
            key(&["Role", "role", "description"]).unwrap_or("task"),
        ),
        _ => (
            name,
            key(&["toolSummary", "description", "query", "Path"]).unwrap_or(""),
        ),
    };
    let subject = cap_chars(&super::strip_base64_cow(subject), 100);
    cap_chars(
        &collapse_whitespace(&format!("{verb} {subject}")),
        MAX_TOOL_SUMMARY_CHARS,
    )
}

/// Returns `<home>/.multibot/history/<sha256("antigravity:" + sid)[..32]>.history.jsonl`.
/// Strictly under `~/.multibot/history/` (Hard Invariant #2).
pub fn hosted_history_path(home: &Path, session_id: &str) -> PathBuf {
    let digest = sha256_hex(format!("antigravity:{session_id}").as_bytes());
    let sha32 = &digest[..32];
    home.join(".multibot")
        .join("history")
        .join(format!("{sha32}.history.jsonl"))
}

/// Appends one compact NDJSON record terminated with `\n` and flushes immediately.
pub fn append_history_record(path: &Path, record: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    let mut line = serde_json::to_string(record)?;
    line.push('\n');
    file.write_all(line.as_bytes())?;
    file.flush()?;
    Ok(())
}

/// The `brain/` roots the `agy` CLI itself writes conversations into.
pub fn native_brain_roots(home: &Path) -> Vec<PathBuf> {
    [
        home.join(".gemini").join("antigravity-cli").join("brain"),
        home.join(".gemini").join("antigravity").join("brain"),
        home.join(".gemini").join("jetski").join("brain"),
    ]
    .into_iter()
    .filter(|root| root.is_dir())
    .collect()
}

/// The transcript `agy --conversation <id>` itself appends to, if that conversation exists.
pub fn native_brain_transcript(home: &Path, conversation_id: &str) -> Option<PathBuf> {
    if !is_conversation_id(conversation_id) {
        return None;
    }
    native_brain_roots(home).into_iter().find_map(|root| {
        let path = root
            .join(conversation_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        full_transcript_sibling(&path).or_else(|| path.is_file().then_some(path))
    })
}

fn full_transcript_sibling(source: &Path) -> Option<PathBuf> {
    if !source.ends_with(".system_generated/logs/transcript.jsonl") {
        return None;
    }
    let full = source.with_file_name("transcript_full.jsonl");
    full.is_file().then_some(full)
}

/// Also returns the future native path, so an event-driven watcher can follow its creation.
pub fn transcript_target(home: &Path, session_id: &str, source: &Path) -> PathBuf {
    if let Some(full) = full_transcript_sibling(source) {
        return full;
    }
    let metadata = super::MetadataStore::load(home);
    let recorded = metadata
        .get(session_id)
        .and_then(|m| m.native_session_id.clone());
    let conversation = recorded.filter(|id| is_conversation_id(id)).or_else(|| {
        if !source.starts_with(home.join(".multibot/history")) {
            return brain_conversation_id(source);
        }
        use std::io::{BufRead, BufReader, Read};
        let mut reader = BufReader::new(fs::File::open(source).ok()?);
        let mut line = Vec::new();
        let mut conversation = None;
        loop {
            line.clear();
            let n = reader
                .by_ref()
                .take(64 * 1024 + 1)
                .read_until(b'\n', &mut line)
                .ok()?;
            if n == 0 {
                break;
            }
            if line.len() > 64 * 1024 {
                if line.last() != Some(&b'\n') {
                    reader.skip_until(b'\n').ok()?;
                }
                continue;
            }
            if let Ok(value) = serde_json::from_slice::<Value>(&line)
                && value.get("type").and_then(Value::as_str) == Some("multibot_meta")
                && let Some(id) = value
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .filter(|id| is_conversation_id(id))
            {
                conversation = Some(id.to_string());
            }
        }
        conversation
    });
    let Some(conversation) = conversation else {
        return source.to_path_buf();
    };
    native_brain_transcript(home, &conversation).unwrap_or_else(|| {
        home.join(".gemini/antigravity-cli/brain")
            .join(conversation)
            .join(".system_generated/logs/transcript.jsonl")
    })
}

pub fn resolve_transcript(home: &Path, session_id: &str, source: &Path) -> PathBuf {
    let target = transcript_target(home, session_id, source);
    if target.is_file() {
        target
    } else {
        source.to_path_buf()
    }
}

/// Resolves a frozen handover segment from its own path, never from the live chat metadata.
pub fn resolve_source_transcript(home: &Path, source: &Path) -> PathBuf {
    if let Some(full) = full_transcript_sibling(source) {
        return full;
    }
    if !source.starts_with(home.join(".multibot/history")) {
        return source.to_path_buf();
    }
    let conversation = (|| -> Option<String> {
        use std::io::{BufRead, BufReader, Read};
        let mut reader = BufReader::new(fs::File::open(source).ok()?);
        let mut line = Vec::new();
        let mut conversation = None;
        loop {
            line.clear();
            let n = reader
                .by_ref()
                .take(64 * 1024 + 1)
                .read_until(b'\n', &mut line)
                .ok()?;
            if n == 0 {
                break;
            }
            if line.len() > 64 * 1024 {
                if line.last() != Some(&b'\n') {
                    reader.skip_until(b'\n').ok()?;
                }
                continue;
            }
            if let Ok(value) = serde_json::from_slice::<Value>(&line)
                && value.get("type").and_then(Value::as_str) == Some("multibot_meta")
                && let Some(id) = value
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .filter(|id| is_conversation_id(id))
            {
                conversation = Some(id.to_string());
            }
        }
        conversation
    })();
    let Some(conversation) = conversation else {
        return source.to_path_buf();
    };
    native_brain_transcript(home, &conversation).unwrap_or_else(|| {
        home.join(".gemini/antigravity-cli/brain")
            .join(conversation)
            .join(".system_generated/logs/transcript.jsonl")
    })
}

pub fn antigravity_discovery_roots(home: &Path) -> Vec<PathBuf> {
    let candidates = [
        home.join(".multibot").join("history"),
        home.join(".gemini").join("antigravity").join("brain"),
        home.join(".gemini").join("antigravity-cli").join("brain"),
        home.join(".gemini").join("jetski").join("brain"),
        home.join(".antigravity").join("sessions"),
    ];
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in candidates {
        if !root.is_dir() {
            continue;
        }
        let key = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if seen.insert(key) {
            out.push(root);
        }
    }
    out
}

/// True for the shape of an Antigravity conversation uuid (`4d5d5535-249c-...`).
pub fn is_conversation_id(candidate: &str) -> bool {
    let trimmed = candidate.trim();
    trimmed.len() >= 8
        && !trimmed.starts_with('-')
        && trimmed.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// The user's own words from a native `USER_INPUT` row.
///
/// `agy` wraps the prompt in `<USER_REQUEST>`, then appends `<ADDITIONAL_METADATA>` and
/// `<USER_SETTINGS_CHANGE>` blocks. Showing those raw makes the chat read like a log file.
fn native_user_text(content: &str) -> String {
    // A prompt that opens the row is the user's own words even when it quotes a
    // `<SYSTEM_MESSAGE>` block inside it, so read `<USER_REQUEST>` before stripping.
    let outside_system;
    let haystack: &str = if content.trim_start().starts_with("<USER_REQUEST>") {
        content
    } else {
        outside_system = strip_tag_block(content, "SYSTEM_MESSAGE");
        &outside_system
    };
    let mut body = haystack;
    if let Some(start) = haystack.find("<USER_REQUEST>") {
        let after = &haystack[start + "<USER_REQUEST>".len()..];
        body = match after.find("</USER_REQUEST>") {
            Some(end) => &after[..end],
            None => after,
        };
    }
    let mut cleaned = strip_tag_block(body, "ADDITIONAL_METADATA");
    cleaned = strip_tag_block(&cleaned, "USER_SETTINGS_CHANGE");
    cleaned = strip_tag_block(&cleaned, "SYSTEM_MESSAGE");
    multibot_proto::restore_collapsed_slash_quote(cleaned.trim()).into_owned()
}

/// True when `<USER_REQUEST>` sits outside every `<SYSTEM_MESSAGE>` block.
///
/// `agy` logs a background wake whose `<SYSTEM_MESSAGE>` quotes raw command output, so a
/// transcript grep that prints `<USER_REQUEST>` must not turn that row into a chat bubble.
pub(super) fn has_top_level_user_request(content: &str) -> bool {
    let outside = strip_tag_block(content, "SYSTEM_MESSAGE");
    let Some(start) = outside.find("<USER_REQUEST>") else {
        return false;
    };
    outside[start + "<USER_REQUEST>".len()..].contains("</USER_REQUEST>")
}

fn strip_tag_block(text: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        out.push_str(&rest[..start]);
        let after = &rest[start + open.len()..];
        rest = match after.find(&close) {
            Some(end) => &after[end + close.len()..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// The conversation uuid an Antigravity `brain/<uuid>/.../transcript.jsonl` lives under.
///
/// A transcript that sits directly in `brain/` (an older layout) has no conversation folder
/// and keeps whichever id the provider derives from its own file name.
pub fn brain_conversation_id(path: &Path) -> Option<String> {
    let mut parts = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>();
    parts.reverse();
    for (index, part) in parts.iter().enumerate() {
        if *part == "brain"
            && index >= 2
            && let Some(id) = parts.get(index - 1)
            && !id.is_empty()
        {
            return Some((*id).to_string());
        }
    }
    None
}

mod acp;
mod delivered;
mod notices;
mod parser;
mod stream;
pub use acp::AgyAcpAccumulator;
pub use delivered::{
    append_delivered_prompt, is_delivered_prompts_path, merge_delivered_prompts,
};
#[cfg(test)]
pub use delivered::{delivered_prompts_path, read_delivered_prompts};
pub use notices::{append_turn_notice, merge_turn_notices, overlay_latest_notice};
pub use stream::{AgyStreamAccumulator, AgyStreamOutput};

fn extract_agy_tool_diff(tool_name: &str, params: &Value) -> Option<DiffBlock> {
    let kind = tool_name
        .rsplit('.')
        .next()
        .unwrap_or(tool_name)
        .to_ascii_lowercase();
    let path = params
        .get("file_path")
        .or_else(|| params.get("path"))
        .and_then(Value::as_str)
        .map(String::from);
    match kind.as_str() {
        "edit" | "edit_file" => {
            let old = params
                .get("old_string")
                .and_then(Value::as_str)
                .unwrap_or("");
            let new = params
                .get("new_string")
                .and_then(Value::as_str)
                .unwrap_or("");
            build_diff_block(path, compute_unified_diff_lines(old, new, 1))
        }
        "write" | "write_file" | "write_to_file" => {
            let content = params.get("content").and_then(Value::as_str)?;
            build_diff_block(path, content.lines().map(|l| format!("+{l}")).collect())
        }
        _ => None,
    }
}

fn extract_agy_todos(tool_name: &str, params: &Value) -> Vec<TodoItem> {
    let kind = tool_name.to_ascii_lowercase();
    if !matches!(kind.as_str(), "todowrite" | "todo_write" | "update_plan") {
        return Vec::new();
    }
    let arr = params
        .get("todos")
        .or_else(|| params.get("plan"))
        .and_then(Value::as_array);
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_TODOS)
        .filter_map(|item| {
            let content = item
                .get("content")
                .or_else(|| item.get("step"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .map(parse_todo_status)
                .unwrap_or(TodoStatus::Pending);
            Some(TodoItem {
                content: sanitize_todo_content(content),
                status,
            })
        })
        .collect()
}

fn parse_tool_status_str(s: &str) -> ToolStatus {
    match s.trim().to_ascii_lowercase().as_str() {
        "running" | "pending" | "in_progress" => ToolStatus::Running,
        "error" | "failed" | "canceled" => ToolStatus::Error,
        _ => ToolStatus::Completed, // handles "completed", "ok", "success"
    }
}

fn parse_row_timestamp(row: &Value) -> Option<i64> {
    row.get("timestamp_ms").and_then(Value::as_i64).or_else(|| {
        row.get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso_ms)
    })
}

fn parse_row_todos(row: &Value) -> Vec<TodoItem> {
    row.get("todos")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .take(MAX_TODOS)
                .filter_map(|item| {
                    let content = item
                        .get("content")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let status = item
                        .get("status")
                        .and_then(Value::as_str)
                        .map(parse_todo_status)
                        .unwrap_or(TodoStatus::Pending);
                    Some(TodoItem {
                        content: sanitize_todo_content(content),
                        status,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl AgentProvider for AntigravityProvider {
    fn kind(&self) -> AgentKind {
        AgentKind::Antigravity
    }

    fn discover_paths(
        &self,
        home: &Path,
        limit: usize,
        keep: &dyn Fn(&Path, i64) -> bool,
    ) -> Vec<(PathBuf, i64)> {
        let mut files = Vec::new();
        for (priority, root) in antigravity_discovery_roots(home).into_iter().enumerate() {
            let walker = WalkDir::new(&root).max_depth(5).into_iter().filter_entry(|entry| {
                if entry.depth() == 0 || !entry.file_type().is_dir() {
                    return true;
                }
                let name = entry.file_name().to_string_lossy();
                if matches!(
                    name.as_ref(),
                    "steps"
                        | "chunks"
                        | "media"
                        | "scratch"
                        | "messages"
                        | "node_modules"
                        | ".git"
                        | "tool-results"
                        | "subagents"
                        | "artifacts"
                ) {
                    return false;
                }
                // `.system_generated` also holds thousands of per-step folders; only `logs`
                // carries transcripts.
                if entry
                    .path()
                    .parent()
                    .and_then(|parent| parent.file_name())
                    .and_then(|parent| parent.to_str())
                    .is_some_and(|parent| parent == ".system_generated")
                {
                    return name.as_ref() == "logs";
                }
                true
            });
            for entry in walker.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl")
                    || is_delivered_prompts_path(path)
                    || notices::is_notices_path(path)
                    || full_transcript_sibling(path).is_some()
                {
                    continue;
                }
                if let Ok(meta) = fs::metadata(path)
                    && let Ok(modified) = meta.modified()
                {
                    let ts = system_time_ms(modified);
                    // Cheapest check first: a symlink escaping the root is rare, a stale
                    // transcript is the common case on a long-lived home directory.
                    if keep(path, ts) && is_safe_transcript_path(path, &root) {
                        files.push((priority, path.to_path_buf(), ts));
                    }
                }
            }
        }
        // Prefer ~/.multibot/history (priority 0) first when deduplicating by session_id,
        // otherwise newest mtime first.
        files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.2.cmp(&a.2)));
        let mut out = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut seen_transcripts = HashSet::new();
        for (_, path, ts) in files {
            let sid = self
                .extract_header_meta(&path)
                .session_id_hint
                .unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .map(|s| s.strip_suffix(".history").unwrap_or(s))
                        .unwrap_or("session")
                        .to_string()
                });
            let authoritative = resolve_transcript(home, &sid, &path);
            if seen_ids.insert(sid) && seen_transcripts.insert(authoritative) {
                out.push((path, ts));
            }
            if out.len() >= limit {
                break;
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.1));
        out
    }

    fn extract_header_meta(&self, path: &Path) -> HeaderMeta {
        let mut meta = HeaderMeta::default();
        let mut assistant_title = None;
        for line in read_header_lines_bounded(path, 24) {
            let Ok(val) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let top_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            if top_type.eq_ignore_ascii_case("SYSTEM_MESSAGE")
                || top_type.eq_ignore_ascii_case("CHECKPOINT")
                || top_type.eq_ignore_ascii_case("GENERIC")
                || (top_type.eq_ignore_ascii_case("USER_INPUT")
                    && val
                        .get("source")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.to_ascii_uppercase().starts_with("SYSTEM")))
            {
                continue;
            }
            if top_type == "multibot_meta" {
                if let Some(sid) = val
                    .get("session_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    meta.session_id_hint = Some(sid.to_string());
                }
                if let Some(cwd) = val
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    meta.cwd = Some(cwd.to_string());
                }
                if let Some(title) = val
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    meta.title_hint = Some(truncate_title(title, 64));
                }
                if let Some(model) = val
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    meta.model = Some(cap_chars(model.trim(), 128));
                }
                continue;
            }
            if meta.session_id_hint.is_none()
                && let Some(sid) = val
                    .get("session_id")
                    .or_else(|| val.get("conversation_id"))
                    .or_else(|| {
                        val.get("step_update")
                            .and_then(|u| u.get("conversation_id"))
                    })
                    .or_else(|| val.get("result").and_then(|r| r.get("conversation_id")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            {
                meta.session_id_hint = Some(sid.to_string());
            }
            if meta.model.is_none()
                && let Some(model) = val
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            {
                meta.model = Some(cap_chars(model.trim(), 128));
            }
            if meta.cwd.is_none() {
                meta.cwd = val
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from);
            }
            if assistant_title.is_none() && top_type.eq_ignore_ascii_case("PLANNER_RESPONSE") {
                let text = val.get("content").and_then(Value::as_str).unwrap_or("");
                let cleaned = strip_base64_in_str(&strip_system_reminders(text));
                assistant_title = cleaned
                    .lines()
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .map(|s| truncate_title(s, 64));
            }
            if meta.title_hint.is_none() {
                let native_user = if top_type.eq_ignore_ascii_case("USER_INPUT") {
                    val.get("content")
                        .and_then(Value::as_str)
                        .map(native_user_text)
                } else {
                    None
                };
                let candidate = val
                    .get("title")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or(native_user)
                    .or_else(|| {
                        val.get("row")
                            .filter(|r| r.get("role").and_then(Value::as_str) == Some("user"))
                            .and_then(|r| r.get("text"))
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                    .or_else(|| {
                        val.get("step_update")
                            .filter(|u| {
                                u.get("step_type").and_then(Value::as_str) == Some("user_input")
                            })
                            .and_then(|u| u.get("text").or_else(|| u.get("content")))
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                    .or_else(|| {
                        if matches!(
                            val.get("role").and_then(Value::as_str),
                            Some("user" | "human")
                        ) {
                            val.get("text")
                                .or_else(|| val.get("content"))
                                .and_then(Value::as_str)
                                .map(String::from)
                        } else {
                            None
                        }
                    });
                if let Some(t) = candidate {
                    let scrubbed = strip_base64_in_str(&strip_system_reminders(&t));
                    if let Some(first) = scrubbed.lines().map(str::trim).find(|l| !l.is_empty()) {
                        meta.title_hint = Some(truncate_title(first, 64));
                    }
                }
            }
        }
        // A `brain/<conversation-uuid>/.../transcript.jsonl` body never names its own
        // conversation, so take the id from the folder. Without this every Antigravity
        // transcript collapses onto the stem `transcript` and they dedupe into one chat.
        if meta.session_id_hint.is_none() {
            meta.session_id_hint = brain_conversation_id(path);
        }
        if meta.title_hint.is_none() && brain_conversation_id(path).is_some() {
            meta.title_hint =
                assistant_title.or_else(|| Some("Antigravity conversation".to_string()));
        }
        meta
    }

    fn parse_lines(&self, lines: &[LineSlice<'_>]) -> ParsedSlice {
        self.parse_records(lines)
    }
}

#[cfg(test)]
#[path = "antigravity_tests.rs"]
mod tests;
