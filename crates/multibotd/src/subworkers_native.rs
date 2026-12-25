//! Subagents a chat runs inside its own process (Claude's `Agent` tool, Antigravity's
//! `invoke_subagent`). They have no pid, so only transcripts reveal them.
//!
//! Entries carry `pid: 0` and are display-only. They must never reach
//! `subworkers::snapshot_for_session`, whose pids get signalled.

use crate::providers::antigravity::{is_conversation_id, native_brain_transcript};
use crate::providers::{LiveActivity, MetadataStore, parse_iso_ms, system_time_ms, truncate_title};
use crate::subworkers::ticket;
use multibot_proto::{AgentKind, SessionSummary, SubworkerInfo};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const PARENT_TAIL_BYTES: u64 = 64 * 1024;
const CHILD_TAIL_BYTES: u64 = 16 * 1024;
const CLAUDE_FRESH_MS: i64 = 90_000;
const ANTIGRAVITY_FRESH_MS: i64 = 120_000;
const MAX_SUBAGENTS: usize = 32;
const MAX_DIR_ENTRIES: usize = 1024;
const MAX_LABEL_CHARS: usize = 80;

#[cold]
#[inline(never)]
pub(crate) fn append_active_native_subagents(
    home: &Path,
    metadata: &MetadataStore,
    active: &HashMap<String, u32>,
    session: &mut SessionSummary,
    now_ms: i64,
) {
    if session.archived {
        return;
    }
    let mut found = match session.agent {
        AgentKind::Claude => claude_subagents(home, metadata, active, session, now_ms),
        AgentKind::Antigravity if session.working => {
            antigravity_subagents(home, metadata, session, now_ms).unwrap_or_default()
        }
        _ => return,
    };
    // Directory order is not stable, and any difference between ticks is pushed to every client.
    found.sort_by(|a, b| (a.started_at_ms, &a.label).cmp(&(b.started_at_ms, &b.label)));
    session.subworkers.append(&mut found);
}

#[cold]
#[inline(never)]
fn native_worker(
    session: &SessionSummary,
    label: &str,
    runtime: &str,
    started_at_ms: Option<i64>,
) -> SubworkerInfo {
    SubworkerInfo {
        pid: 0,
        label: truncate_title(label, MAX_LABEL_CHARS),
        ticket: ticket(label),
        cwd: session.cwd.clone(),
        runtime: Some(runtime.into()),
        model: None,
        started_at_ms,
    }
}

#[cold]
#[inline(never)]
fn is_fresh(meta: &fs::Metadata, now_ms: i64, max_age_ms: i64) -> bool {
    meta.modified()
        .is_ok_and(|at| now_ms.saturating_sub(system_time_ms(at)) <= max_age_ms)
}

/// The last `max` bytes of `path`, starting at a line boundary.
#[cold]
#[inline(never)]
fn read_tail(path: &Path, max: u64) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.take(max).read_to_end(&mut bytes).ok()?;
    if start > 0 {
        let cut = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |newline| newline + 1);
        bytes.drain(..cut);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cold]
#[inline(never)]
fn claude_subagents(
    home: &Path,
    metadata: &MetadataStore,
    active: &HashMap<String, u32>,
    session: &SessionSummary,
    now_ms: i64,
) -> Vec<SubworkerInfo> {
    let source = Path::new(&session.source_path);
    if source.extension().is_none_or(|ext| ext != "jsonl") {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(source.with_extension("").join("subagents")) else {
        return Vec::new();
    };
    // The cap counts fresh transcripts, so a pile of finished ones cannot hide a live one.
    let fresh: Vec<(PathBuf, fs::Metadata)> = entries
        .take(MAX_DIR_ENTRIES)
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if !name.starts_with("agent-") || !name.ends_with(".jsonl") {
                return None;
            }
            let meta = entry.metadata().ok()?;
            is_fresh(&meta, now_ms, CLAUDE_FRESH_MS).then(|| (entry.path(), meta))
        })
        .take(MAX_SUBAGENTS)
        .collect();
    if fresh.is_empty() || !claude_held_open(home, metadata, active, session, source) {
        return Vec::new();
    }
    fresh
        .iter()
        .filter_map(|(path, meta)| claude_subagent(session, path, meta))
        .collect()
}

/// Background agents outlive the parent's turn, so a chat that reads idle still counts while
/// its Claude process is alive.
#[cold]
#[inline(never)]
fn claude_held_open(
    home: &Path,
    metadata: &MetadataStore,
    active: &HashMap<String, u32>,
    session: &SessionSummary,
    source: &Path,
) -> bool {
    let transcript_id = source.file_stem().and_then(|stem| stem.to_str());
    let native_id = metadata
        .get(&session.id)
        .and_then(|entry| entry.native_session_id.as_deref());
    // `LiveActivity` leaves out chats this daemon hosts, so `active` has to cover those.
    session.working
        || [Some(session.id.as_str()), transcript_id, native_id]
            .into_iter()
            .flatten()
            .any(|id| active.contains_key(id))
        || transcript_id.is_some_and(|id| LiveActivity::cached(home).is_live(id))
}

#[cold]
#[inline(never)]
fn claude_subagent(
    session: &SessionSummary,
    path: &Path,
    meta: &fs::Metadata,
) -> Option<SubworkerInfo> {
    let details = read_tail(&path.with_extension("meta.json"), CHILD_TAIL_BYTES)
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_default();
    // Claude sets this when the agent stops, including stops that leave no final answer.
    if details.get("finished").and_then(Value::as_bool) == Some(true)
        || claude_finished(&read_tail(path, CHILD_TAIL_BYTES)?)
    {
        return None;
    }
    let label = ["description", "agentType"]
        .into_iter()
        .filter_map(|key| details.get(key).and_then(Value::as_str))
        .find(|text| !text.trim().is_empty())
        .unwrap_or("Claude subagent");
    // Creation time, not mtime: a start that moves would push an update on every tick.
    let started_at_ms = meta.created().ok().map(system_time_ms);
    Some(native_worker(session, label, "claude", started_at_ms))
}

/// Whether the last conversation record is a final answer. Hook `attachment` records often
/// follow it, so they are skipped.
#[cold]
#[inline(never)]
fn claude_finished(tail: &str) -> bool {
    for line in tail.lines().rev() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match record.get("type").and_then(Value::as_str) {
            Some("result") => return true,
            Some("user") => return false,
            Some("assistant") => {
                let message = &record["message"];
                let calls_tool = message["content"]
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_use"));
                return message["stop_reason"] == "end_turn" && !calls_tool;
            }
            _ => {}
        }
    }
    false
}

struct AntigravityChild {
    id: String,
    label: String,
    started_at_ms: Option<i64>,
    done: bool,
}

#[cold]
#[inline(never)]
fn antigravity_subagents(
    home: &Path,
    metadata: &MetadataStore,
    session: &SessionSummary,
    now_ms: i64,
) -> Option<Vec<SubworkerInfo>> {
    let transcript = antigravity_transcript(home, metadata, session)?;
    // <brain>/<conversation>/.system_generated/logs/transcript.jsonl
    let brain = transcript.ancestors().nth(4)?;
    let children = antigravity_children(&read_tail(&transcript, PARENT_TAIL_BYTES)?);
    Some(
        children
            .iter()
            .filter(|child| !child.done && antigravity_child_running(brain, child, now_ms))
            .take(MAX_SUBAGENTS)
            .map(|child| native_worker(session, &child.label, "agy", child.started_at_ms))
            .collect(),
    )
}

#[cold]
#[inline(never)]
fn antigravity_transcript(
    home: &Path,
    metadata: &MetadataStore,
    session: &SessionSummary,
) -> Option<PathBuf> {
    let source = Path::new(&session.source_path);
    let path = if source.ends_with(".system_generated/logs/transcript.jsonl") {
        source.to_path_buf()
    } else {
        let conversation = metadata
            .get(&session.id)
            .and_then(|entry| entry.native_session_id.as_deref())
            .unwrap_or(&session.id);
        native_brain_transcript(home, conversation)?
    };
    // The compact log trims long outputs, so the same tail reaches further back.
    let compact = path.with_file_name("transcript.jsonl");
    Some(if compact.is_file() { compact } else { path })
}

/// Replays the launches, reports and kills in a parent transcript tail.
#[cold]
#[inline(never)]
fn antigravity_children(tail: &str) -> Vec<AntigravityChild> {
    let mut launches: Vec<(i64, String)> = Vec::new();
    let mut children: Vec<AntigravityChild> = Vec::new();
    for line in tail.lines() {
        if !["subagent", "sender=", "send_message"]
            .iter()
            .any(|marker| line.contains(marker))
        {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let step = record["step_index"].as_i64();
        let content = record["content"].as_str().unwrap_or_default();
        match record["type"].as_str() {
            Some("GENERIC") => {
                let known = launches
                    .iter()
                    .position(|(result_step, _)| Some(*result_step) == step)
                    .map(|index| launches.swap_remove(index).1);
                if let Some(id) = launched_conversation(content, known.is_some()) {
                    children.push(AntigravityChild {
                        id: id.into(),
                        label: known.unwrap_or_else(|| "Antigravity subagent".into()),
                        started_at_ms: record["created_at"].as_str().and_then(parse_iso_ms),
                        done: false,
                    });
                }
            }
            Some("SYSTEM_MESSAGE") => {
                for child in &mut children {
                    child.done |= content.contains(&format!("sender={}", child.id))
                        || content.contains(&format!("Subagent {} has gone idle", child.id));
                }
            }
            _ => {
                let calls = record["tool_calls"].as_array().into_iter().flatten();
                for (offset, call) in (1i64..).zip(calls) {
                    let args = &call["args"];
                    match call["name"].as_str() {
                        // Each call's result is written at its own step, in call order.
                        Some("invoke_subagent") => {
                            let label = arg_text(args, "Role")
                                .or_else(|| arg_text(args, "TypeName"))
                                .unwrap_or_else(|| "Antigravity subagent".into());
                            launches.extend(step.map(|step| (step + offset, label)));
                        }
                        Some("manage_subagents") => {
                            let action = arg_text(args, "Action").unwrap_or_default();
                            let ids = arg_text(args, "ConversationIds").unwrap_or_default();
                            for child in &mut children {
                                child.done |= action == "kill_all"
                                    || (action == "kill" && ids.contains(&child.id));
                            }
                        }
                        // A new message puts a child that already reported back to work.
                        Some("send_message") => {
                            let recipient = arg_text(args, "Recipient").unwrap_or_default();
                            for child in &mut children {
                                child.done &= child.id != recipient;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    children
}

/// The conversation a launch result names. A denied launch has none, and a command that only
/// prints another transcript does not open with the launch line.
#[cold]
#[inline(never)]
fn launched_conversation(content: &str, known_launch: bool) -> Option<&str> {
    const LAUNCHED: &str = "Created the following subagent";
    let (before, body) = content.split_once(LAUNCHED)?;
    let opens_result = before.lines().all(|line| {
        line.trim().is_empty()
            || line.starts_with("Created At:")
            || line.starts_with("Completed At:")
    });
    if !known_launch && !opens_result {
        return None;
    }
    body.split_once("\"conversationId\"")?
        .1
        .split('"')
        .nth(1)
        .filter(|id| is_conversation_id(id))
}

/// One tool argument as text. The compact log stores every argument JSON-encoded a second time.
#[cold]
#[inline(never)]
fn arg_text(args: &Value, key: &str) -> Option<String> {
    let value = args.get(key)?;
    let text = match value.as_str() {
        Some(raw) => serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.into()),
        None => value.to_string(),
    };
    (!text.trim().is_empty()).then(|| text.trim().to_string())
}

#[cold]
#[inline(never)]
fn antigravity_child_running(brain: &Path, child: &AntigravityChild, now_ms: i64) -> bool {
    let path = brain
        .join(&child.id)
        .join(".system_generated/logs/transcript.jsonl");
    let Ok(meta) = fs::metadata(&path) else {
        // The child writes its log a moment after the launch.
        return child
            .started_at_ms
            .is_some_and(|at| now_ms.saturating_sub(at) <= ANTIGRAVITY_FRESH_MS);
    };
    is_fresh(&meta, now_ms, ANTIGRAVITY_FRESH_MS)
        && read_tail(&path, CHILD_TAIL_BYTES).is_none_or(|tail| !antigravity_finished(&tail))
}

#[cold]
#[inline(never)]
fn antigravity_finished(tail: &str) -> bool {
    let Some(record) = tail
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
    else {
        return false;
    };
    let calls_tool = record["tool_calls"]
        .as_array()
        .is_some_and(|calls| !calls.is_empty());
    record["type"] == "PLANNER_RESPONSE"
        && (record["status"] == "CANCELED" || (record["status"] == "DONE" && !calls_tool))
}

#[cfg(test)]
#[path = "subworkers_native_tests.rs"]
mod tests;
