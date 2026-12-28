use super::*;

/// Preview identity and time belong to a completed prose reply, never tool activity.
pub fn populate_last_assistant_fields(parsed: &mut ParsedSlice) {
    parsed.last_assistant_id = None;
    parsed.last_assistant_ms = None;
    parsed.last_assistant_preview = None;
    parsed.escalation = None;
    for msg in parsed.messages.iter().rev() {
        if parsed.non_final_assistant_ids.contains(&msg.id) {
            continue;
        }
        if let Some((preview, escalation)) = assistant_verdict_preview(msg) {
            parsed.last_assistant_id = Some(msg.id.clone());
            parsed.last_assistant_ms = msg.timestamp_ms;
            parsed.last_assistant_preview = Some(preview);
            parsed.escalation = escalation;
            break;
        }
    }
}

/// Stop hook transitions shared by every provider. Call each one before pushing its message.
///
/// A blocked reply stays visible until the agent directly rewrites it. If the agent carries on
/// working, or the user speaks first, that reply was a real answer and is kept for good.
impl ParsedSlice {
    /// Safe to repeat: providers can log two markers for one block.
    pub(super) fn record_stop_hook_block(&mut self) {
        self.pending_stop_hook_block = true;
    }

    /// A completed prose reply with no tool calls.
    pub(super) fn record_final_reply(&mut self) {
        if self.first_turn_outcome == FirstTurnOutcome::None {
            self.first_turn_outcome = FirstTurnOutcome::FinalAssistantText;
        }
        if !std::mem::take(&mut self.pending_stop_hook_block) {
            return;
        }
        self.suppressed_stop_hook_draft = true;
        let removed =
            suppress_stop_hook_blocked_draft(&mut self.messages, self.stop_hook_draft_floor);
        if let (Some(removed), Some(wake)) = (removed, self.last_background_trigger.as_mut())
            && removed < *wake
        {
            *wake -= 1;
        }
    }

    /// A user message, tool activity or a non-final assistant message.
    pub(super) fn record_other_turn(&mut self) {
        if self.first_turn_outcome == FirstTurnOutcome::None {
            self.first_turn_outcome = FirstTurnOutcome::Other;
        }
        if std::mem::take(&mut self.pending_stop_hook_block) {
            self.stop_hook_draft_floor = self.messages.len();
        }
    }
}

/// Drops visible prose (`MessageBlock::Text`) from the latest assistant reply at or after `floor`,
/// keeping any tool calls. Returns the index of the message when it was removed entirely.
///
/// The walk stops at the nearest human turn, so a blocked draft can never reach past it.
fn suppress_stop_hook_blocked_draft(
    messages: &mut Vec<ChatMessage>,
    floor: usize,
) -> Option<usize> {
    for idx in (floor..messages.len()).rev() {
        if messages[idx].role == MessageRole::User {
            return None;
        }
        if messages[idx].role != MessageRole::Assistant {
            continue;
        }
        if !messages[idx]
            .blocks
            .iter()
            .any(|block| matches!(block, MessageBlock::Text { .. }))
        {
            continue;
        }
        messages[idx]
            .blocks
            .retain(|block| !matches!(block, MessageBlock::Text { .. }));
        messages[idx].text.clear();
        if !messages[idx]
            .blocks
            .iter()
            .any(|block| matches!(block, MessageBlock::ToolUse { .. }))
        {
            messages.remove(idx);
            return Some(idx);
        }
        return None;
    }
    None
}

pub(super) fn parse_escalation(mut text: &str) -> (&str, Option<EscalationSignal>) {
    let mut signal = None;
    loop {
        text = text.trim();
        let marker = [
            ("[notify]", EscalationSignal::Notify),
            ("[notify-valentin]", EscalationSignal::Notify),
            ("<!-- multibot:notify -->", EscalationSignal::Notify),
            ("[silent]", EscalationSignal::Silent),
            ("[no-notify]", EscalationSignal::Silent),
            ("<!-- multibot:silent -->", EscalationSignal::Silent),
        ]
        .into_iter()
        .find_map(|(tag, value)| {
            if text
                .get(..tag.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(tag))
            {
                Some((&text[tag.len()..], value))
            } else if text
                .get(text.len().saturating_sub(tag.len())..)
                .is_some_and(|s| s.eq_ignore_ascii_case(tag))
            {
                Some((&text[..text.len() - tag.len()], value))
            } else {
                None
            }
        });
        let Some((rest, value)) = marker else {
            return (text, signal);
        };
        text = rest;
        // Conflicting markers fail quiet; a permission request still takes priority.
        if signal != Some(EscalationSignal::Silent) {
            signal = Some(value);
        }
    }
}

fn assistant_verdict_preview(msg: &ChatMessage) -> Option<(String, Option<EscalationSignal>)> {
    if msg.role != MessageRole::Assistant
        || msg.blocks.iter().any(|block| {
            matches!(block, MessageBlock::ToolUse { name, .. } if name != "Thinking")
                || matches!(block, MessageBlock::QuestionPrompt { .. })
        })
    {
        return None;
    }
    let text = if msg.text.trim().is_empty() {
        msg.blocks
            .iter()
            .filter_map(|block| match block {
                MessageBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    } else {
        Cow::Borrowed(msg.text.as_str())
    };
    let scrubbed = strip_base64_cow(&text);
    let text = if scrubbed.contains("<system-reminder>") {
        Cow::Owned(strip_system_reminders(&scrubbed))
    } else {
        scrubbed
    };
    let (text, escalation) = parse_escalation(&text);
    if text.is_empty() && escalation.is_some() {
        return Some((String::new(), escalation));
    }
    let start = text.trim_start();
    if start.starts_with("Ran ")
        || start.starts_with("Message queued")
        || start.starts_with('<')
        || start.starts_with("[Message from ")
    {
        return escalation.map(|signal| (String::new(), Some(signal)));
    }
    let mut in_code = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code || line.starts_with('<') || line.starts_with("[Message from ") {
            continue;
        }
        let line = line.trim_start_matches(['#', '>', '-', '+']).trim();
        let linked = if line.contains("](") {
            static LINK_RE: OnceLock<Regex> = OnceLock::new();
            LINK_RE
                .get_or_init(|| {
                    Regex::new(r"!?\[([^\]]*)\]\((?:[^()\s]|\([^()\s]*\))*\)")
                        .expect("valid preview link regex")
                })
                .replace_all(line, "$1")
        } else {
            Cow::Borrowed(line)
        };
        let mut plain = String::with_capacity(MAX_PREVIEW_CHARS + 1);
        let mut chars = linked.chars().peekable();
        let mut count = 0;
        let mut space = false;
        while let Some(ch) = chars.next() {
            if matches!(ch, '`' | '*') {
                continue;
            }
            if ch == '_' && chars.peek() == Some(&'_') {
                chars.next();
                continue;
            }
            if ch.is_whitespace() {
                space = !plain.is_empty();
                continue;
            }
            if space {
                plain.push(' ');
                count += 1;
                space = false;
            }
            plain.push(ch);
            count += 1;
            if count > MAX_PREVIEW_CHARS {
                break;
            }
        }
        if plain.is_empty()
            || plain.starts_with("Ran ")
            || plain.starts_with("Message queued")
            || plain == "[image omitted]"
        {
            continue;
        }
        return Some((cap_chars(&plain, MAX_PREVIEW_CHARS), escalation));
    }
    escalation.map(|signal| (String::new(), Some(signal)))
}

pub fn cap_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn strip_base64_cow(s: &str) -> Cow<'_, str> {
    if !contains_ascii_ci(s.as_bytes(), b"data:image/")
        && !s
            .as_bytes()
            .split(|&b| !is_raw_b64_body(b))
            .any(|run| run.len() >= RAW_BASE64_MIN_LEN)
    {
        return Cow::Borrowed(s);
    }
    const DATA_IMAGE_PATTERN: &str = r#"(?i:data:image/[^;\s"'<>)]+;base64,)[A-Za-z0-9+/=_-]+"#;
    static BASE64_RE: OnceLock<Regex> = OnceLock::new();
    let re = BASE64_RE.get_or_init(|| {
        Regex::new(&format!(
            r#"{DATA_IMAGE_PATTERN}|(?P<url>(?i:https?://[^\s"'<>)]+))|[A-Za-z0-9+/]{{256,}}={{0,2}}"#,
        ))
        .expect("valid base64 regex")
    });
    re.replace_all(s, |caps: &regex::Captures<'_>| {
        if let Some(url) = caps.name("url") {
            // URL tokens protect raw base64, but never embedded image data URIs.
            static DATA_IMAGE_RE: OnceLock<Regex> = OnceLock::new();
            let image_re = DATA_IMAGE_RE
                .get_or_init(|| Regex::new(DATA_IMAGE_PATTERN).expect("valid data image regex"));
            image_re
                .replace_all(url.as_str(), "[image omitted]")
                .into_owned()
        } else {
            "[image omitted]".to_string()
        }
    })
}

pub fn strip_base64_in_str(s: &str) -> String {
    strip_base64_cow(s).into_owned()
}

pub fn clean_tool_value(val: &Value) -> Value {
    match val {
        Value::String(s) => Value::String(strip_base64_in_str(s)),
        Value::Array(arr) => Value::Array(arr.iter().map(clean_tool_value).collect()),
        Value::Object(map) => {
            if let Some(t) = map.get("type").and_then(Value::as_str)
                && matches!(t, "image" | "input_image" | "output_image" | "base64")
            {
                return Value::String("[image omitted]".to_string());
            }
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if k == "base64" {
                    continue;
                }
                out.insert(k.clone(), clean_tool_value(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub fn tool_text(val: &Value) -> String {
    let cleaned = clean_tool_value(val);
    tool_text_cleaned(&cleaned)
}

pub(super) fn tool_text_cleaned(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .map(tool_text_cleaned)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => {
            if let Some(t) = map.get("text").and_then(Value::as_str) {
                t.to_string()
            } else {
                serde_json::to_string(val).unwrap_or_default()
            }
        }
        other => other.to_string(),
    }
}

pub fn combine_tool_detail(input: &str, output: &str) -> String {
    let in_trimmed = input.trim();
    let out_trimmed = output.trim();
    if in_trimmed.is_empty() {
        return cap_chars(out_trimmed, MAX_TOOL_DETAIL_CHARS);
    }
    if out_trimmed.is_empty() {
        return cap_chars(in_trimmed, MAX_TOOL_DETAIL_CHARS);
    }
    let head = cap_chars(in_trimmed, MAX_TOOL_INPUT_PRE_PAIR_CHARS);
    cap_chars(&format!("{head}\n\n{out_trimmed}"), MAX_TOOL_DETAIL_CHARS)
}

pub fn basename_str(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(path)
}

pub fn format_tool_summary(name: &str, raw_args: &Value) -> String {
    let parsed_args: Value = match raw_args {
        Value::String(s) => {
            serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({ "input": s }))
        }
        other => other.clone(),
    };
    let mut kind = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
    let mut path = parsed_args
        .get("file_path")
        .or_else(|| parsed_args.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("file")
        .to_string();

    if kind == "apply_patch" {
        static PATCH_HDR_RE: OnceLock<Regex> = OnceLock::new();
        let re = PATCH_HDR_RE.get_or_init(|| {
            Regex::new(r"\*\*\* (Update|Add|Delete) File: ([^\r\n]+)")
                .expect("valid patch header regex")
        });
        let patch_str = parsed_args
            .get("input")
            .and_then(Value::as_str)
            .or_else(|| raw_args.as_str())
            .unwrap_or("");
        if let Some(cap) = re.captures(patch_str) {
            let action = cap.get(1).map(|m| m.as_str()).unwrap_or("Update");
            path = cap
                .get(2)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or(path);
            kind = match action {
                "Add" => "write".to_string(),
                "Delete" => "delete".to_string(),
                _ => "edit".to_string(),
            };
        }
    }

    let raw_summary = match kind.as_str() {
        "edit" | "multiedit" | "apply_patch" | "edit_file" => {
            format!("Edited {}", basename_str(&path))
        }
        "delete" => {
            format!("Deleted {}", basename_str(&path))
        }
        "write" | "write_file" | "write_to_file" => {
            format!("Wrote {}", basename_str(&path))
        }
        "read" | "read_file" | "view_file" => {
            format!("Read {}", basename_str(&path))
        }
        "bash" | "shell" | "exec_command" | "local_shell" | "run_command" => {
            let desc = parsed_args
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let cmd_str = match parsed_args
                .get("command")
                .or_else(|| parsed_args.get("cmd"))
            {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => "command".to_string(),
            };
            let label = desc
                .map(|d| d.to_string())
                .unwrap_or_else(|| cap_chars(&strip_base64_cow(&cmd_str), 60));
            format!("Ran {label}")
        }
        "grep" | "glob" | "grep_search" => {
            let pat = parsed_args
                .get("pattern")
                .or_else(|| parsed_args.get("query"))
                .and_then(Value::as_str)
                .unwrap_or("files");
            format!("Searched {pat}")
        }
        "webfetch" => {
            let url = parsed_args
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("url");
            let host = url
                .split("://")
                .last()
                .unwrap_or(url)
                .split('/')
                .next()
                .unwrap_or(url);
            format!("Fetched {host}")
        }
        "websearch" => {
            let q = parsed_args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("");
            format!("Searched web {q}")
        }
        "task" | "agent" => {
            let d = parsed_args
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("task");
            format!("Agent: {d}")
        }
        _ => name.to_string(),
    };

    let clean = collapse_whitespace(&strip_base64_in_str(&raw_summary));
    cap_chars(&clean, MAX_TOOL_SUMMARY_CHARS)
}

pub fn append_diff_counts_to_summary(summary: &str, diff: &DiffBlock) -> String {
    static TRAILING_COUNTS_RE: OnceLock<Regex> = OnceLock::new();
    let re = TRAILING_COUNTS_RE
        .get_or_init(|| Regex::new(r"(?-u) \+\d+ -\d+$").expect("valid diff count regex"));
    let base = re.replace(summary, "");
    cap_chars(
        &format!("{base} +{} -{}", diff.added, diff.removed),
        MAX_TOOL_SUMMARY_CHARS,
    )
}

/// Pure-Rust LCS unified diff body lines with `context` lines around edits (`' '`, `'-'`, `'+'`).
pub fn extract_image_blocks(text: &str) -> Vec<MessageBlock> {
    // Every supported image URL or local path contains a slash.
    if !text.contains('/') {
        return Vec::new();
    }
    static MD_IMG_RE: OnceLock<Regex> = OnceLock::new();
    static URL_IMG_RE: OnceLock<Regex> = OnceLock::new();
    static LOCAL_IMG_RE: OnceLock<Regex> = OnceLock::new();

    let md_re = MD_IMG_RE
        .get_or_init(|| Regex::new(r"!\[([^\]]*)\]\(([^)\s]+)\)").expect("valid md img regex"));
    let url_re = URL_IMG_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:https?://[^\s<>")'\]]+\.(?:png|jpe?g|gif|webp)(?:\?[^\s<>")'\]]*)?|https?://screencast2\.com/[^\s<>")'\]]+|\bscreencast2\.com/[^\s<>")'\]]+)"#,
        )
        .expect("valid url img regex")
    });
    let local_re = LOCAL_IMG_RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:~/\.multibot/uploads/[^\s<>")'\]]+|(?:/[^\s<>")'\]]+)+)\.(?:png|jpe?g|gif|webp)"#)
            .expect("valid local img regex")
    });

    let scrubbed = strip_base64_cow(text);
    let mut blocks = Vec::new();
    let mut seen: HashSet<(Option<String>, Option<String>)> = HashSet::new();
    let mut url_spans: Vec<(usize, usize)> = Vec::new();

    let mut push_image = |url: Option<String>, local_path: Option<String>, alt: String| {
        if blocks.len() >= MAX_IMAGES_PER_MESSAGE {
            return;
        }
        let key = (url.clone(), local_path.clone());
        if seen.insert(key) {
            blocks.push(MessageBlock::Image {
                url,
                local_path,
                alt,
            });
        }
    };

    let starts_with_ignore_ascii_case = |s: &str, prefix: &str| {
        s.len() >= prefix.len()
            && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    };

    for cap in md_re.captures_iter(&scrubbed) {
        let alt = cap
            .get(1)
            .map(|m| m.as_str().trim().to_string())
            .unwrap_or_default();
        let Some(target_m) = cap.get(2) else {
            continue;
        };
        let target = target_m.as_str().trim();
        if target.is_empty() || starts_with_ignore_ascii_case(target, "data:") {
            continue;
        }
        if starts_with_ignore_ascii_case(target, "http://")
            || starts_with_ignore_ascii_case(target, "https://")
        {
            url_spans.push((target_m.start(), target_m.end()));
            push_image(Some(target.to_string()), None, alt);
        } else if starts_with_ignore_ascii_case(target, "screencast2.com/") {
            url_spans.push((target_m.start(), target_m.end()));
            push_image(Some(format!("https://{target}")), None, alt);
        } else if (target.starts_with('/') && !target.starts_with("//")) || target.starts_with("~/")
        {
            push_image(None, Some(target.to_string()), alt);
        }
    }

    for m in url_re.find_iter(&scrubbed) {
        url_spans.push((m.start(), m.end()));
        let raw = m.as_str().trim_end_matches(['.', ',', ';', ':', ')']);
        let normalized = if starts_with_ignore_ascii_case(raw, "http://")
            || starts_with_ignore_ascii_case(raw, "https://")
        {
            raw.to_string()
        } else {
            format!("https://{raw}")
        };
        push_image(Some(normalized), None, String::new());
    }

    for m in local_re.find_iter(&scrubbed) {
        let raw = m.as_str().trim_end_matches(['.', ',', ';', ':', ')']);
        // Never treat protocol-relative `//host/...` as a local path.
        if raw.starts_with("//") {
            continue;
        }
        // Skip any local match that overlaps a previously captured URL span.
        if url_spans
            .iter()
            .any(|&(u_start, u_end)| m.start() < u_end && m.end() > u_start)
        {
            continue;
        }
        // Require start-of-string or a clean whitespace / opening delimiter immediately before.
        let valid_prefix = m.start() == 0
            || scrubbed
                .get(..m.start())
                .and_then(|s| s.chars().next_back())
                .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '<'));
        if !valid_prefix {
            continue;
        }
        push_image(None, Some(raw.to_string()), String::new());
    }

    blocks
}

pub fn parse_todo_status(raw: &str) -> TodoStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "completed" | "done" => TodoStatus::Completed,
        "in_progress" | "in-progress" | "active" => TodoStatus::InProgress,
        _ => TodoStatus::Pending,
    }
}

pub fn sanitize_todo_content(s: &str) -> String {
    cap_chars(strip_base64_cow(s).trim(), MAX_TODO_CONTENT_CHARS)
}

pub fn parse_prompt_questions(val: &Value) -> Vec<PromptQuestion> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(MAX_QUESTIONS) {
        let Some(question_raw) = item
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let question = strip_base64_in_str(question_raw);
        let header = strip_base64_in_str(
            item.get("header")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim(),
        );
        let multi_select = item
            .get("multiSelect")
            .or_else(|| item.get("multi_select"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut options = Vec::new();
        if let Some(opts) = item.get("options").and_then(Value::as_array) {
            for opt in opts.iter().take(MAX_OPTIONS_PER_QUESTION) {
                if let Some(label_raw) = opt
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let label = strip_base64_in_str(label_raw);
                    let description = strip_base64_in_str(
                        opt.get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim(),
                    );
                    options.push(PromptOption { label, description });
                }
            }
        }
        if !options.is_empty() {
            out.push(PromptQuestion {
                question,
                header,
                multi_select,
                options,
            });
        }
    }
    out
}

pub fn strip_system_reminders(text: &str) -> String {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    if !text.contains(OPEN) {
        return text.to_string();
    }

    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while let Some(rel_open) = text[pos..].find(OPEN) {
        let open_idx = pos + rel_open;
        let search_close_from = open_idx + OPEN.len();
        let Some(rel_close) = text[search_close_from..].find(CLOSE) else {
            break;
        };
        let close_end = search_close_from + rel_close + CLOSE.len();

        let before_slice = &text[pos..open_idx];
        let line_start_in_before = before_slice.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let leading_ws_only = before_slice[line_start_in_before..]
            .bytes()
            .all(|b| b == b' ' || b == b'\t');
        let out_has_line_content = if line_start_in_before == 0 {
            let out_line_start = out.rfind('\n').map(|i| i + 1).unwrap_or(0);
            !out[out_line_start..]
                .bytes()
                .all(|b| b == b' ' || b == b'\t')
        } else {
            false
        };

        let after_slice = &text[close_end..];
        let trailing_ws_len = after_slice
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let after_ws = &after_slice[trailing_ws_len..];
        let trailing_nl_len = if after_ws.starts_with("\r\n") {
            Some(2usize)
        } else if after_ws.starts_with('\n') {
            Some(1usize)
        } else if after_ws.is_empty() {
            Some(0usize)
        } else {
            None
        };

        if leading_ws_only
            && !out_has_line_content
            && let Some(nl_len) = trailing_nl_len
        {
            if line_start_in_before > 0 {
                out.push_str(&before_slice[..line_start_in_before]);
            } else {
                let out_line_start = out.rfind('\n').map(|i| i + 1).unwrap_or(0);
                out.truncate(out_line_start);
            }
            pos = close_end + trailing_ws_len + nl_len;
        } else {
            out.push_str(before_slice);
            pos = close_end;
        }
    }
    out.push_str(&text[pos..]);
    out
}

pub fn strip_tracking_suffix(text: &str) -> (String, Option<String>) {
    static TRACK_RE: OnceLock<Regex> = OnceLock::new();
    let re = TRACK_RE.get_or_init(|| {
        Regex::new(r"(?-u)\n\[mp:([0-9a-f]{16})\]\s*$").expect("valid tracking regex")
    });
    if let Some(cap) = re.captures(text) {
        let id = cap.get(1).map(|m| m.as_str().to_string());
        let cleaned = re.replace(text, "").into_owned();
        (cleaned, id)
    } else {
        (text.to_string(), None)
    }
}

pub fn extract_text_content(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if let Some(s) = item.as_str() {
                    out.push(s.to_string());
                } else if matches!(
                    item.get("type").and_then(Value::as_str),
                    Some("text" | "output_text" | "input_text")
                ) && let Some(t) = item.get("text").and_then(Value::as_str)
                {
                    out.push(t.to_string());
                }
            }
            out.join("\n")
        }
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}
