use super::{
    AgentProvider, HeaderMeta, LineSlice, MAX_TODOS, MAX_TOOL_DETAIL_CHARS, ParsedSlice,
    TailActivity, append_diff_counts_to_summary, build_diff_block, cap_chars, combine_tool_detail,
    compute_unified_diff_lines, extract_image_blocks, extract_text_content, format_tool_summary,
    is_safe_transcript_path, parse_iso_ms, parse_prompt_questions, parse_todo_status,
    populate_last_assistant_fields, read_header_lines_bounded, sanitize_todo_content,
    strip_base64_cow, strip_base64_in_str, strip_system_reminders, strip_tracking_suffix,
    system_time_ms, tool_text, truncate_title,
};
use multibot_proto::{
    AgentKind, ChatMessage, DiffBlock, MessageBlock, MessageRole, PromptQuestion, TodoItem,
    TodoStatus, ToolStatus,
};
use regex::Regex;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use walkdir::WalkDir;

pub struct ClaudeProvider;

fn is_synthetic_model(model: &str) -> bool {
    model.trim().eq_ignore_ascii_case("<synthetic>")
}

/// Exact parity with Claude CLI sanitized project directory names.
pub fn sanitize_claude_project_dir(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn claude_discovery_roots(home: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cfg) = std::env::var("CLAUDE_CONFIG_DIR") {
        let trimmed = cfg.trim();
        if !trimmed.is_empty() {
            let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
                home.join(rest)
            } else {
                PathBuf::from(trimmed)
            };
            candidates.push(expanded.join("projects"));
        }
    }
    candidates.push(home.join(".claude").join("projects"));
    candidates.push(home.join(".config").join("claude").join("projects"));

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

pub fn format_claude_model(raw: &str) -> String {
    static MODEL_RE: OnceLock<Regex> = OnceLock::new();
    let stripped = raw.trim().strip_prefix("claude-").unwrap_or(raw.trim());
    let re = MODEL_RE.get_or_init(|| {
        Regex::new(r"^(?i)(opus|sonnet|fable|haiku)-(\d+)-(\d+)").expect("valid claude model regex")
    });
    let formatted = if let Some(cap) = re.captures(stripped) {
        let family = match cap[1].to_ascii_lowercase().as_str() {
            "opus" => "Opus",
            "sonnet" => "Sonnet",
            "fable" => "Fable",
            "haiku" => "Haiku",
            _ => &cap[1],
        };
        format!("{family} {}.{}", &cap[2], &cap[3])
    } else {
        stripped.to_string()
    };
    cap_chars(&formatted, 128)
}

enum UserCleanOutcome {
    Drop {
        interrupted: bool,
    },
    Keep {
        text: String,
        quoted_id: Option<String>,
    },
}

fn clean_claude_user_text(raw: &str) -> UserCleanOutcome {
    static PASTED_LINE_RE: OnceLock<Regex> = OnceLock::new();
    static PASTED_INLINE_RE: OnceLock<Regex> = OnceLock::new();
    static CMD_NAME_RE: OnceLock<Regex> = OnceLock::new();
    static CMD_MSG_RE: OnceLock<Regex> = OnceLock::new();
    static CMD_ARGS_RE: OnceLock<Regex> = OnceLock::new();
    static MENTION_NOTE_RE: OnceLock<Regex> = OnceLock::new();
    static LOCAL_CMD_RE: OnceLock<Regex> = OnceLock::new();

    // 1. Strip <system-reminder>
    let mut text = strip_system_reminders(raw);

    // 2. Interrupt & task-notification drop
    let trimmed = text.trim();
    if trimmed == "[Request interrupted by user]"
        || trimmed == "[Request interrupted by user for tool use]"
    {
        return UserCleanOutcome::Drop { interrupted: true };
    }
    let trimmed_start = text.trim_start();
    if trimmed_start.starts_with("<task-notification>")
        || trimmed_start.starts_with("<agent-message")
        || trimmed_start.starts_with("[Subagent hand-back]")
    {
        return UserCleanOutcome::Drop { interrupted: false };
    }

    // 3. Unwrap <pasted_content>
    let lower = text.to_ascii_lowercase();
    if lower.contains("<pasted_content") || lower.contains("</pasted_content") {
        let line_re = PASTED_LINE_RE.get_or_init(|| {
            Regex::new(r"(?im)^[ \t]*</?pasted_content\b[^>]*>[ \t]*\r?\n?")
                .expect("valid pasted line regex")
        });
        let inline_re = PASTED_INLINE_RE.get_or_init(|| {
            Regex::new(r"(?i)</?pasted_content\b[^>]*>").expect("valid pasted inline regex")
        });
        let s1 = line_re.replace_all(&text, "");
        text = inline_re.replace_all(&s1, " ").trim().to_string();
    }

    // 4. Convert <command-name> / <command-message> + <command-args>
    let cmd_match = if text.contains("<command-name>") {
        let re = CMD_NAME_RE.get_or_init(|| {
            Regex::new(r"(?s)<command-name>\s*(.*?)\s*</command-name>")
                .expect("valid command-name regex")
        });
        re.captures(&text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_string())
    } else if text.contains("<command-message>") {
        let re = CMD_MSG_RE.get_or_init(|| {
            Regex::new(r"(?s)<command-message>\s*(.*?)\s*</command-message>")
                .expect("valid command-message regex")
        });
        re.captures(&text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_string())
    } else {
        None
    };

    if let Some(mut cmd) = cmd_match
        && !cmd.is_empty()
    {
        if !cmd.starts_with('/') {
            cmd.insert(0, '/');
        }
        let args_re = CMD_ARGS_RE.get_or_init(|| {
            Regex::new(r"(?s)<command-args>(.*?)</command-args>").expect("valid command-args regex")
        });
        let mention_re = MENTION_NOTE_RE.get_or_init(|| {
            Regex::new(
                r"(?s)\n\n\((?:This line is addressed to .*? or relay it unless you are also asked|Valentin wrote this to you\. It also mentions .*? or relay it)\.\)\s*$",
            )
            .expect("valid mention note regex")
        });
        let raw_args = args_re
            .captures(&text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
            .unwrap_or("");
        let clean_args = mention_re.replace(raw_args, "");
        text = command_reply(&cmd, clean_args.trim());
    }

    // 5. Strip <local-command-stdout|stderr|caveat> (Rust-regex safe alternation, NO \1)
    if text.contains("<local-command-") {
        let local_re = LOCAL_CMD_RE.get_or_init(|| {
            Regex::new(
                r"(?s)<local-command-stdout>.*?</local-command-stdout>|<local-command-stderr>.*?</local-command-stderr>|<local-command-caveat>.*?</local-command-caveat>",
            )
            .expect("valid local-command regex")
        });
        text = local_re.replace_all(&text, "").into_owned();
    }

    // 6. Strip tracking suffix \n[mp:<16hex>] and scrub inline base64 images
    let (cleaned, quoted_id) = strip_tracking_suffix(&text);
    let final_text = strip_base64_in_str(&cleaned).trim().to_string();

    if final_text.is_empty() {
        UserCleanOutcome::Drop { interrupted: false }
    } else {
        UserCleanOutcome::Keep {
            text: final_text,
            quoted_id,
        }
    }
}

fn command_reply(cmd: &str, args: &str) -> String {
    if args.is_empty() {
        return cmd.to_string();
    }
    let lines: Vec<&str> = args.lines().collect();
    let mut quote_end = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        if lines[i].starts_with('>') {
            quote_end = i + 1;
            i += 1;
        } else if lines[i].trim().is_empty() && quote_end > 0 {
            // Check if another quote line follows this blank line
            if lines[i + 1..].iter().any(|l| l.starts_with('>'))
                && lines[i + 1..]
                    .iter()
                    .find(|l| !l.trim().is_empty())
                    .is_some_and(|l| l.starts_with('>'))
            {
                i += 1;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    if quote_end > 0 {
        let quote = lines[..quote_end].join("\n").trim_end().to_string();
        let own = lines[quote_end..].join("\n").trim().to_string();
        if !own.is_empty() {
            let sep = if own.contains('\n') { "\n" } else { " " };
            return format!("{quote}\n\n{cmd}{sep}{own}");
        }
    }
    format!("{cmd} {args}").trim().to_string()
}

fn extract_claude_input_diff(name: &str, input: &Value) -> Option<DiffBlock> {
    let kind = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
    let path = input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)
        .map(String::from);

    match kind.as_str() {
        "write" => {
            let content = input.get("content").and_then(Value::as_str)?;
            let lines: Vec<String> = content.lines().map(|l| format!("+{l}")).collect();
            build_diff_block(path, lines)
        }
        "edit" => {
            let edits = match input.get("edits") {
                Some(edits) => edits.as_array()?.as_slice(),
                None => std::slice::from_ref(input),
            };
            let mut lines = Vec::new();
            for edit in edits {
                let old = edit
                    .get("old_string")
                    .or_else(|| edit.get("oldText"))
                    .and_then(Value::as_str)?;
                let new = edit
                    .get("new_string")
                    .or_else(|| edit.get("newText"))
                    .and_then(Value::as_str)?;
                lines.extend(compute_unified_diff_lines(old, new, 1));
            }
            build_diff_block(path, lines)
        }
        "multiedit" => {
            let edits = input.get("edits").and_then(Value::as_array)?;
            let mut all_lines = Vec::new();
            for edit in edits {
                let old = edit.get("old_string").and_then(Value::as_str).unwrap_or("");
                let new = edit.get("new_string").and_then(Value::as_str).unwrap_or("");
                all_lines.extend(compute_unified_diff_lines(old, new, 1));
            }
            build_diff_block(path, all_lines)
        }
        _ => None,
    }
}

fn extract_claude_result_diff(event: &Value) -> Option<DiffBlock> {
    let result = event.get("toolUseResult")?.as_object()?;
    let path = result
        .get("filePath")
        .or_else(|| result.get("file_path"))
        .and_then(Value::as_str)
        .map(String::from);

    let mut lines = Vec::new();
    if let Some(patches) = result.get("structuredPatch").and_then(Value::as_array) {
        for hunk in patches {
            if let Some(hunk_lines) = hunk.get("lines").and_then(Value::as_array) {
                for l in hunk_lines.iter().filter_map(Value::as_str) {
                    if l.starts_with('+') || l.starts_with('-') || l.starts_with(' ') {
                        lines.push(l.to_string());
                    }
                }
            }
        }
    }

    if lines.is_empty()
        && result.get("type").and_then(Value::as_str) == Some("create")
        && let Some(content) = result.get("content").and_then(Value::as_str)
    {
        lines = content.lines().map(|l| format!("+{l}")).collect();
    }

    build_diff_block(path, lines)
}

struct OpenToolRef {
    msg_idx: usize,
    block_idx: usize,
    raw_input_detail: String,
    is_task_create: bool,
    task_internal_id: Option<String>,
}

struct PendingQuestionRef {
    call_id: String,
    msg_idx: usize,
    block_idx: usize,
    questions: Vec<PromptQuestion>,
}

struct TaskEntry {
    id: String,
    content: String,
    status: TodoStatus,
}

/// Claude's internal agents are children of a chat, never sidebar sessions.
pub fn is_subagent_transcript_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("agent-"))
        || path
            .components()
            .any(|part| part.as_os_str() == "subagents")
}

impl AgentProvider for ClaudeProvider {
    fn kind(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn discover_paths(
        &self,
        home: &Path,
        limit: usize,
        keep: &dyn Fn(&Path, i64) -> bool,
    ) -> Vec<(PathBuf, i64)> {
        let mut files = Vec::new();
        for root in claude_discovery_roots(home) {
            for entry in WalkDir::new(&root).max_depth(3).into_iter().flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl")
                    || is_subagent_transcript_path(path)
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
                        files.push((path.to_path_buf(), ts));
                    }
                }
            }
        }
        files.sort_by_key(|a| std::cmp::Reverse(a.1));
        files.truncate(limit);
        files
    }

    fn extract_header_meta(&self, path: &Path) -> HeaderMeta {
        let mut meta = HeaderMeta::default();
        let mut custom_title_found = false;

        for line in read_header_lines_bounded(path, 32) {
            let Ok(val) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if is_filtered_claude_entry(&val) {
                continue;
            }
            meta.effective_permission =
                super::claude_permissions::init_permission(&val).or(meta.effective_permission);
            meta.effort = super::reported_effort(
                val.get("effort")
                    .or_else(|| val.get("reasoning_effort"))
                    .and_then(Value::as_str),
            )
            .or(meta.effort);
            if meta.cwd.is_none() {
                meta.cwd = val
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from);
            }
            if meta.model.is_none()
                && let Some(m) = val
                    .get("message")
                    .and_then(|m| m.get("model"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty() && !is_synthetic_model(s))
            {
                meta.model = Some(format_claude_model(m));
            }
            if let Some(custom) = val
                .get("customTitle")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                meta.title_hint = Some(truncate_title(custom, 64));
                custom_title_found = true;
            }
            if !custom_title_found
                && meta.title_hint.is_none()
                && val.get("type").and_then(Value::as_str) == Some("user")
                && let Some(content) = val
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .or_else(|| val.get("content"))
            {
                let raw_text = extract_text_content(content);
                if let UserCleanOutcome::Keep { text, .. } = clean_claude_user_text(&raw_text)
                    && let Some(first) = text.lines().map(str::trim).find(|l| !l.is_empty())
                {
                    meta.title_hint = Some(truncate_title(first, 64));
                }
            }
        }
        meta
    }

    fn parse_lines(&self, lines: &[LineSlice<'_>]) -> ParsedSlice {
        self.parse_records(lines, Some)
    }
}

mod parser;

fn is_filtered_claude_entry(val: &Value) -> bool {
    val.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || val.get("isMeta").and_then(Value::as_bool) == Some(true)
        || val.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
        || val
            .get("isVisibleInTranscriptOnly")
            .and_then(Value::as_bool)
            == Some(true)
}

enum ClaudeImagePart {
    Block(MessageBlock),
    OmittedBase64,
    None,
}

fn is_omitted_or_data_image_url(u: &str) -> bool {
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

fn extract_image_part(part: &Value) -> ClaudeImagePart {
    let source = part.get("source").unwrap_or(part);
    if source.get("type").and_then(Value::as_str) == Some("base64") {
        return ClaudeImagePart::OmittedBase64;
    }
    let raw_url = source
        .get("url")
        .or_else(|| part.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(u) = raw_url
        && is_omitted_or_data_image_url(u)
    {
        return ClaudeImagePart::OmittedBase64;
    }
    let url = raw_url.map(String::from);
    let raw_local = source
        .get("path")
        .or_else(|| source.get("local_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(p) = raw_local
        && is_omitted_or_data_image_url(p)
    {
        return ClaudeImagePart::OmittedBase64;
    }
    let local_path = raw_local.map(String::from);
    if url.is_none() && local_path.is_none() {
        if source.get("data").is_some() || part.get("data").is_some() {
            return ClaudeImagePart::OmittedBase64;
        }
        return ClaudeImagePart::None;
    }
    let alt = part
        .get("alt")
        .and_then(Value::as_str)
        .map(strip_base64_in_str)
        .unwrap_or_default();
    ClaudeImagePart::Block(MessageBlock::Image {
        url,
        local_path,
        alt,
    })
}

fn task_entries_to_todos(entries: &[TaskEntry]) -> Vec<TodoItem> {
    entries
        .iter()
        .take(MAX_TODOS)
        .map(|t| TodoItem {
            content: t.content.clone(),
            status: t.status,
        })
        .collect()
}

fn extract_task_id_from_output(output: &str) -> Option<String> {
    static TASK_ID_RE: OnceLock<Regex> = OnceLock::new();
    let re =
        TASK_ID_RE.get_or_init(|| Regex::new(r"(?i)task\s*#?(\d+)").expect("valid task id regex"));
    re.captures(output)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

#[cfg(test)]
#[path = "claude_tests.rs"]
mod tests;
