use super::{
    AgentProvider, HeaderMeta, LineSlice, MAX_TODOS, MAX_TOOL_DETAIL_CHARS, ParsedSlice,
    TailActivity, append_diff_counts_to_summary, build_diff_block, cap_chars, combine_tool_detail,
    extract_image_blocks, extract_text_content, format_tool_summary, is_safe_transcript_path,
    parse_iso_ms, parse_prompt_questions, parse_todo_status, populate_last_assistant_fields,
    read_header_lines_bounded, sanitize_todo_content, strip_base64_cow, strip_base64_in_str,
    strip_system_reminders, strip_tracking_suffix, system_time_ms, tool_text, truncate_title,
};
use multibot_proto::{
    AgentKind, ChatMessage, DiffBlock, MessageBlock, MessageRole, PromptQuestion, TodoItem,
    TodoStatus, ToolStatus,
};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use walkdir::WalkDir;

pub struct CodexProvider;

pub fn codex_discovery_roots(home: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(codex_home) = std::env::var("CODEX_HOME") {
        let trimmed = codex_home.trim();
        if !trimmed.is_empty() {
            let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
                home.join(rest)
            } else {
                PathBuf::from(trimmed)
            };
            candidates.push(expanded.join("sessions"));
        }
    }
    candidates.push(home.join(".codex").join("sessions"));
    candidates.push(home.join(".multibot/codex"));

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

fn extract_uuid_from_rollout_stem(stem: &str) -> Option<String> {
    static UUID_TAIL_RE: OnceLock<Regex> = OnceLock::new();
    let re = UUID_TAIL_RE.get_or_init(|| {
        Regex::new(
            r"([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})$",
        )
        .expect("valid uuid regex")
    });
    re.captures(stem)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

fn extract_codex_apply_patch_diff(args: &Value) -> Option<DiffBlock> {
    static PATCH_HDR_RE: OnceLock<Regex> = OnceLock::new();
    let re = PATCH_HDR_RE.get_or_init(|| {
        Regex::new(r"\*\*\* (Update|Add|Delete) File: ([^\r\n]+)")
            .expect("valid patch header regex")
    });
    let patch_str = args
        .get("input")
        .and_then(Value::as_str)
        .or_else(|| args.as_str())?;
    let path = re
        .captures(patch_str)
        .and_then(|c| c.get(2))
        .map(|m| m.as_str().trim().to_string());

    let mut lines = Vec::new();
    for l in patch_str.lines() {
        if l.starts_with("*** ") || l.starts_with("@@") {
            continue;
        }
        if l.starts_with('+') || l.starts_with('-') || l.starts_with(' ') {
            lines.push(l.to_string());
        }
    }
    build_diff_block(path, lines)
}

fn check_structured_failure(val: &Value, depth: usize) -> Option<bool> {
    if depth > 4 {
        return None;
    }
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if (trimmed.starts_with('{') && trimmed.ends_with('}'))
                || (trimmed.starts_with('[') && trimmed.ends_with(']'))
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    return check_structured_failure(&parsed, depth + 1);
                }
            }
            None
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(res) = check_structured_failure(item, depth + 1) {
                    return Some(res);
                }
            }
            None
        }
        Value::Object(map) => {
            if map.get("is_error").and_then(Value::as_bool) == Some(true) {
                return Some(true);
            }
            if map.get("success").and_then(Value::as_bool) == Some(false) {
                return Some(true);
            }
            if let Some(err) = map.get("error") {
                let truthy = match err {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    Value::String(s) => !s.trim().is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                    Value::Number(n) => n.as_i64().unwrap_or(1) != 0,
                };
                if truthy {
                    return Some(true);
                }
            }
            if let Some(status) = map.get("status").and_then(Value::as_str) {
                match status.to_ascii_lowercase().as_str() {
                    "error" | "failed" | "failure" => return Some(true),
                    "ok" | "success" | "succeeded" | "completed" => return Some(false),
                    _ => {}
                }
            }
            if let Some(ec) = map.get("exit_code") {
                if let Some(n) = ec.as_i64() {
                    return Some(n != 0);
                }
                if let Some(s) = ec.as_str()
                    && let Ok(n) = s.trim().parse::<i64>()
                {
                    return Some(n != 0);
                }
            }
            for v in map.values() {
                if let Some(res) = check_structured_failure(v, depth + 1) {
                    return Some(res);
                }
            }
            None
        }
        _ => None,
    }
}

pub fn codex_tool_failed(payload: &Value, output_text: &str) -> bool {
    if let Some(res) = check_structured_failure(payload, 0) {
        return res;
    }
    static ERR_PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    static EXIT_CODE_RE: OnceLock<Regex> = OnceLock::new();

    let err_re = ERR_PREFIX_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|\n)(?:Error:|Failed to |apply_patch verification failed:)")
            .expect("valid codex err regex")
    });
    if err_re.is_match(output_text) {
        return true;
    }
    let exit_re = EXIT_CODE_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:Exit code:\s*|Process exited with code\s+)(-?\d+)")
            .expect("valid codex exit regex")
    });
    for cap in exit_re.captures_iter(output_text) {
        if let Some(code_str) = cap.get(1)
            && let Ok(code) = code_str.as_str().parse::<i64>()
            && code != 0
        {
            return true;
        }
    }
    false
}

fn is_omitted_or_data_url(u: &str) -> bool {
    let trimmed = u.trim();
    if trimmed.eq_ignore_ascii_case("[image omitted]")
        || (trimmed.len() >= 5 && trimmed.as_bytes()[..5].eq_ignore_ascii_case(b"data:"))
    {
        return true;
    }
    let is_http = (trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"http://"))
        || (trimmed.len() >= 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://"));
    !is_http && strip_base64_cow(trimmed).trim() == "[image omitted]"
}

fn extract_codex_content_images(content: &Value) -> (Vec<MessageBlock>, bool) {
    let Some(parts) = content.as_array() else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut had_omitted_base64 = false;
    for part in parts {
        let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(ptype, "input_image" | "image_url" | "image") {
            let source = part.get("source").unwrap_or(part);
            if source.get("type").and_then(Value::as_str) == Some("base64") {
                had_omitted_base64 = true;
                continue;
            }
            let raw_url = part
                .get("image_url")
                .and_then(|v| v.as_str().or_else(|| v.get("url").and_then(Value::as_str)))
                .or_else(|| source.get("url").and_then(Value::as_str))
                .or_else(|| part.get("url").and_then(Value::as_str))
                .map(str::trim)
                .filter(|u| !u.is_empty());
            if let Some(u) = raw_url {
                if is_omitted_or_data_url(u) {
                    had_omitted_base64 = true;
                } else if (u.len() >= 7 && u.as_bytes()[..7].eq_ignore_ascii_case(b"http://"))
                    || (u.len() >= 8 && u.as_bytes()[..8].eq_ignore_ascii_case(b"https://"))
                {
                    out.push(MessageBlock::Image {
                        url: Some(u.to_string()),
                        local_path: None,
                        alt: String::new(),
                    });
                } else {
                    out.push(MessageBlock::Image {
                        url: None,
                        local_path: Some(u.to_string()),
                        alt: String::new(),
                    });
                }
            } else if source.get("data").is_some() || part.get("data").is_some() {
                had_omitted_base64 = true;
            }
        }
    }
    (out, had_omitted_base64)
}

fn is_duplicate_adjacent(
    messages: &[ChatMessage],
    role: MessageRole,
    text: &str,
    timestamp_ms: Option<i64>,
) -> bool {
    let Some(last) = messages.last() else {
        return false;
    };
    if last.role != role {
        return false;
    }
    if last.text.trim() != text.trim() {
        return false;
    }
    if last
        .blocks
        .iter()
        .any(|b| matches!(b, MessageBlock::ToolUse { .. }))
    {
        return false;
    }
    match (last.timestamp_ms, timestamp_ms) {
        (Some(a), Some(b)) => (a - b).abs() <= 2_000,
        _ => true,
    }
}

struct OpenCodexTool {
    msg_idx: usize,
    block_idx: usize,
    raw_input_detail: String,
}

struct PendingCodexQuestion {
    call_id: String,
    msg_idx: usize,
    block_idx: usize,
    questions: Vec<PromptQuestion>,
}

mod parser;

#[cfg(test)]
#[path = "codex_tests.rs"]
mod tests;
