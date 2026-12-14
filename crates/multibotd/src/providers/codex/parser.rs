use super::*;

impl AgentProvider for CodexProvider {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn discover_paths(
        &self,
        home: &Path,
        limit: usize,
        keep: &dyn Fn(&Path, i64) -> bool,
    ) -> Vec<(PathBuf, i64)> {
        let mut rollout_files = Vec::new();
        let mut other_files = Vec::new();
        for root in codex_discovery_roots(home) {
            for entry in WalkDir::new(&root).max_depth(5).into_iter().flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                if let Ok(meta) = fs::metadata(path)
                    && let Ok(modified) = meta.modified()
                {
                    let ts = system_time_ms(modified);
                    // Cheapest check first: a symlink escaping the root is rare, a stale
                    // transcript is the common case on a long-lived home directory.
                    if !keep(path, ts) || !is_safe_transcript_path(path, &root) {
                        continue;
                    }
                    let is_rollout = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("rollout-"));
                    if is_rollout {
                        rollout_files.push((path.to_path_buf(), ts));
                    } else {
                        other_files.push((path.to_path_buf(), ts));
                    }
                }
            }
        }
        let mut files = if rollout_files.is_empty() {
            other_files
        } else {
            rollout_files.extend(other_files);
            rollout_files
        };
        files.sort_by_key(|a| std::cmp::Reverse(a.1));
        files.truncate(limit);
        files
    }

    fn extract_header_meta(&self, path: &Path) -> HeaderMeta {
        let mut meta = codex_header_meta(path);
        // A thread renamed inside Codex only carries that name in
        // `~/.codex/session_index.jsonl`, so fall back to it when the transcript is silent.
        if meta.title_hint.is_none()
            && let Some(id) = meta.session_id_hint.clone()
        {
            meta.title_hint = codex_index_candidates(path)
                .into_iter()
                .find_map(|index| {
                    let names = crate::providers::codex_thread_names(&index)?;
                    names.get(id.as_str()).cloned()
                })
                .map(|name| truncate_title(name.as_str(), 64));
        }
        meta
    }

    fn parse_lines(&self, lines: &[LineSlice<'_>]) -> ParsedSlice {
        self.parse_lines_impl(lines)
    }
}

/// The plain transcript header scan, without any native thread-index fallback.
pub(super) fn codex_header_meta(path: &Path) -> HeaderMeta {
    {
        let mut meta = HeaderMeta::default();
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            meta.session_id_hint = extract_uuid_from_rollout_stem(stem);
        }
        for line in read_header_lines_bounded(path, 24) {
            let Ok(val) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let top_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            let payload = val.get("payload").unwrap_or(&val);
            match top_type {
                "session_meta" => {
                    if let Some(id) = payload
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        meta.session_id_hint = Some(id.to_string());
                    }
                    if meta.cwd.is_none() {
                        meta.cwd = payload
                            .get("cwd")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from);
                    }
                    if meta.model.is_none() {
                        meta.model = payload
                            .get("model")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| cap_chars(s.trim(), 128));
                    }
                }
                "turn_context" => {
                    meta.effort = crate::providers::reported_effort(
                        payload
                            .get("effort")
                            .or_else(|| payload.get("reasoning_effort"))
                            .and_then(Value::as_str),
                    )
                    .or(meta.effort);
                    if meta.cwd.is_none() {
                        meta.cwd = payload
                            .get("cwd")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from);
                    }
                    // The newest turn wins: a resumed thread can switch models mid-chat.
                    if let Some(model) = payload
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        meta.model = Some(cap_chars(model.trim(), 128));
                    }
                }
                "event_msg" => {
                    if meta.title_hint.is_none()
                        && payload.get("type").and_then(Value::as_str) == Some("user_message")
                        && let Some(m) = payload.get("message").and_then(Value::as_str)
                    {
                        let cleaned = strip_system_reminders(m);
                        let (cleaned, _) = strip_tracking_suffix(&cleaned);
                        let cleaned = strip_base64_in_str(&cleaned);
                        if let Some(first) = cleaned.lines().map(str::trim).find(|l| !l.is_empty())
                        {
                            meta.title_hint = Some(truncate_title(first, 64));
                        }
                    }
                }
                "response_item" => {
                    if meta.title_hint.is_none()
                        && payload.get("type").and_then(Value::as_str) == Some("message")
                        && payload.get("role").and_then(Value::as_str) == Some("user")
                        && let Some(c) = payload.get("content")
                    {
                        let raw = extract_text_content(c);
                        let cleaned = strip_system_reminders(&raw);
                        let (cleaned, _) = strip_tracking_suffix(&cleaned);
                        let cleaned = strip_base64_in_str(&cleaned);
                        if let Some(first) = cleaned.lines().map(str::trim).find(|l| !l.is_empty())
                        {
                            meta.title_hint = Some(truncate_title(first, 64));
                        }
                    }
                }
                _ => {}
            }
        }
        meta
    }
}

impl CodexProvider {
    fn parse_lines_impl(&self, lines: &[LineSlice<'_>]) -> ParsedSlice {
        let mut parsed = ParsedSlice::default();
        let mut open_tools: HashMap<String, OpenCodexTool> = HashMap::new();
        let mut completed_tool_ids: HashSet<String> = HashSet::new();
        let mut pending_questions: Vec<PendingCodexQuestion> = Vec::new();

        for line in lines {
            let Ok(line_str) = std::str::from_utf8(line.bytes) else {
                continue;
            };
            let trimmed = line_str.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let timestamp_ms = val
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_iso_ms);
            let top_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            let payload = val.get("payload").unwrap_or(&val);

            match top_type {
                "session_meta" => {
                    if parsed.tail_activity == TailActivity::Unknown {
                        parsed.tail_activity = TailActivity::Idle;
                    }
                    if let Some(id) = payload
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        parsed.session_id_hint = Some(id.to_string());
                    }
                    if let Some(cwd) = payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        parsed.cwd = Some(cwd.to_string());
                    }
                    if let Some(model) = payload
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        parsed.model = Some(cap_chars(model.trim(), 128));
                    }
                }
                "turn_context" => {
                    parsed.effort = crate::providers::reported_effort(
                        payload
                            .get("effort")
                            .or_else(|| payload.get("reasoning_effort"))
                            .and_then(Value::as_str),
                    )
                    .or(parsed.effort);
                    if let Some(model) = payload
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        parsed.model = Some(cap_chars(model.trim(), 128));
                    }
                    if let Some(cwd) = payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        parsed.cwd = Some(cwd.to_string());
                    }
                }
                "event_msg" => {
                    let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
                    match ptype {
                        "token_count" => {
                            if let Some(info) = payload.get("info").filter(|v| !v.is_null()) {
                                parsed.context_tokens = info
                                    .get("last_token_usage")
                                    .and_then(|usage| usage.get("total_tokens"))
                                    .and_then(Value::as_u64)
                                    .or(parsed.context_tokens);
                                parsed.context_limit = info
                                    .get("model_context_window")
                                    .and_then(Value::as_u64)
                                    .filter(|n| *n > 0)
                                    .or(parsed.context_limit);
                            }
                        }
                        "user_message" => {
                            let raw = payload.get("message").and_then(Value::as_str).unwrap_or("");
                            let cleaned = strip_system_reminders(raw);
                            let (cleaned, quoted_id) = strip_tracking_suffix(&cleaned);
                            let text = strip_base64_in_str(&cleaned).trim().to_string();
                            if !text.is_empty()
                                && !is_duplicate_adjacent(
                                    &parsed.messages,
                                    MessageRole::User,
                                    &text,
                                    timestamp_ms,
                                )
                            {
                                let mut blocks = vec![MessageBlock::Text { text: text.clone() }];
                                blocks.extend(extract_image_blocks(&text));
                                parsed.messages.push(ChatMessage {
                                    id: format!("codex-{}", line.start_offset),
                                    role: MessageRole::User,
                                    text,
                                    timestamp_ms,
                                    blocks,
                                    source_byte_range: Some((line.start_offset, line.end_offset)),
                                    quoted_message_id: quoted_id,
                                    ..Default::default()
                                });
                                parsed.tail_activity = TailActivity::Working;
                            }
                        }
                        "agent_message" => {
                            let raw = payload.get("message").and_then(Value::as_str).unwrap_or("");
                            let text = strip_base64_in_str(&strip_system_reminders(raw))
                                .trim()
                                .to_string();
                            if !text.is_empty()
                                && !is_duplicate_adjacent(
                                    &parsed.messages,
                                    MessageRole::Assistant,
                                    &text,
                                    timestamp_ms,
                                )
                            {
                                if payload
                                    .get("phase")
                                    .and_then(Value::as_str)
                                    .is_some_and(|phase| phase != "final_answer")
                                {
                                    parsed
                                        .non_final_assistant_ids
                                        .insert(format!("codex-{}", line.start_offset));
                                }
                                let mut blocks = vec![MessageBlock::Text { text: text.clone() }];
                                blocks.extend(extract_image_blocks(&text));
                                parsed.messages.push(ChatMessage {
                                    id: format!("codex-{}", line.start_offset),
                                    role: MessageRole::Assistant,
                                    text,
                                    timestamp_ms,
                                    blocks,
                                    source_byte_range: Some((line.start_offset, line.end_offset)),
                                    ..Default::default()
                                });
                                parsed.tail_activity = if parsed
                                    .non_final_assistant_ids
                                    .contains(&format!("codex-{}", line.start_offset))
                                {
                                    TailActivity::Working
                                } else {
                                    TailActivity::Idle
                                };
                            }
                        }
                        "turn_aborted" | "turn_completed" | "interrupted" => {
                            parsed.tail_activity = TailActivity::Idle;
                        }
                        _ => {}
                    }
                }
                "response_item" => {
                    let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
                    match ptype {
                        "message" => {
                            let role = match payload.get("role").and_then(Value::as_str) {
                                Some("user") => MessageRole::User,
                                Some("assistant") => MessageRole::Assistant,
                                _ => continue,
                            };
                            let content_val = payload.get("content").unwrap_or(&Value::Null);
                            let raw_text = extract_text_content(content_val);
                            let cleaned = strip_system_reminders(&raw_text);
                            let (cleaned, quoted_id) = if role == MessageRole::User {
                                strip_tracking_suffix(&cleaned)
                            } else {
                                (cleaned, None)
                            };
                            let mut text = strip_base64_in_str(&cleaned).trim().to_string();
                            let (mut images, had_omitted_base64) =
                                extract_codex_content_images(content_val);
                            if had_omitted_base64 {
                                if text.is_empty() {
                                    text = "[image omitted]".to_string();
                                } else if !text.contains("[image omitted]") {
                                    text.push_str("\n[image omitted]");
                                }
                            }
                            images.extend(extract_image_blocks(&text));

                            if text.is_empty() && images.is_empty() {
                                continue;
                            }
                            if !text.is_empty()
                                && is_duplicate_adjacent(
                                    &parsed.messages,
                                    role,
                                    &text,
                                    timestamp_ms,
                                )
                            {
                                continue;
                            }
                            let mut blocks = Vec::new();
                            if !text.is_empty() {
                                blocks.push(MessageBlock::Text { text: text.clone() });
                            }
                            blocks.extend(images);
                            if role == MessageRole::Assistant
                                && payload
                                    .get("phase")
                                    .and_then(Value::as_str)
                                    .is_some_and(|phase| phase != "final_answer")
                            {
                                parsed
                                    .non_final_assistant_ids
                                    .insert(format!("codex-{}", line.start_offset));
                            }
                            parsed.messages.push(ChatMessage {
                                id: format!("codex-{}", line.start_offset),
                                role,
                                text,
                                timestamp_ms,
                                blocks,
                                source_byte_range: Some((line.start_offset, line.end_offset)),
                                quoted_message_id: quoted_id,
                                ..Default::default()
                            });
                            parsed.tail_activity = match role {
                                MessageRole::User => TailActivity::Working,
                                _ if parsed
                                    .non_final_assistant_ids
                                    .contains(&format!("codex-{}", line.start_offset)) =>
                                {
                                    TailActivity::Working
                                }
                                _ => TailActivity::Idle,
                            };
                        }
                        "reasoning" => {
                            // What Codex reasoned is a card of its own, the way Antigravity's
                            // thinking block is, never assistant prose.
                            let text = reasoning_text(payload);
                            if text.trim().is_empty() {
                                continue;
                            }
                            let block = MessageBlock::ToolUse {
                                call_id: payload
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(|id| format!("reasoning-{id}"))
                                    .unwrap_or_else(|| format!("reasoning-{}", line.start_offset)),
                                name: "Thinking".to_string(),
                                summary: "Thinking".to_string(),
                                detail: cap_chars(&text, MAX_TOOL_DETAIL_CHARS),
                                status: ToolStatus::Completed,
                                diff: None,
                                output: None,
                            };
                            push_codex_tool_block(&mut parsed, block, timestamp_ms, line);
                        }
                        "web_search_call" => {
                            let query = payload
                                .get("query")
                                .and_then(Value::as_str)
                                .or_else(|| payload.pointer("/action/query").and_then(Value::as_str))
                                .unwrap_or("");
                            let block = MessageBlock::ToolUse {
                                call_id: payload
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(|id| format!("web-search-{id}"))
                                    .unwrap_or_else(|| format!("web-search-{}", line.start_offset)),
                                name: "WebSearch".to_string(),
                                summary: format_tool_summary(
                                    "websearch",
                                    &serde_json::json!({"query": query}),
                                ),
                                detail: cap_chars(query, MAX_TOOL_DETAIL_CHARS),
                                status: ToolStatus::Completed,
                                diff: None,
                                output: None,
                            };
                            push_codex_tool_block(&mut parsed, block, timestamp_ms, line);
                        }
                        "function_call" | "custom_tool_call" | "local_shell_call" => {
                            let Some(call_id) = payload
                                .get("call_id")
                                .or_else(|| payload.get("id"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            else {
                                continue;
                            };
                            let name = payload.get("name").and_then(Value::as_str).unwrap_or(
                                if ptype == "local_shell_call" {
                                    "local_shell"
                                } else {
                                    "Tool"
                                },
                            );
                            let raw_args = payload
                                .get("arguments")
                                .or_else(|| payload.get("input"))
                                .or_else(|| payload.get("action"))
                                .unwrap_or(&Value::Null);
                            let args: Value = match raw_args {
                                Value::String(s) => serde_json::from_str::<Value>(s)
                                    .unwrap_or_else(|_| Value::String(s.clone())),
                                other => other.clone(),
                            };

                            let mut msg_todos = Vec::new();
                            if name == "update_plan"
                                && let Some(plan) = args.get("plan").and_then(Value::as_array)
                            {
                                let todos: Vec<TodoItem> = plan
                                    .iter()
                                    .take(MAX_TODOS)
                                    .filter_map(|item| {
                                        let step = item
                                            .get("step")
                                            .or_else(|| item.get("content"))
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())?;
                                        let status = item
                                            .get("status")
                                            .and_then(Value::as_str)
                                            .map(parse_todo_status)
                                            .unwrap_or(TodoStatus::Pending);
                                        Some(TodoItem {
                                            content: sanitize_todo_content(step),
                                            status,
                                        })
                                    })
                                    .collect();
                                parsed.todos = todos.clone();
                                msg_todos = todos;
                            }

                            let mut summary = format_tool_summary(name, &args);
                            let raw_detail = tool_text(&args);
                            let detail = cap_chars(&raw_detail, MAX_TOOL_DETAIL_CHARS);
                            let diff = if name.eq_ignore_ascii_case("apply_patch") {
                                extract_codex_apply_patch_diff(&args)
                            } else {
                                None
                            };
                            if let Some(ref d) = diff {
                                summary = append_diff_counts_to_summary(&summary, d);
                            }

                            let tool_block = MessageBlock::ToolUse {
                                call_id: call_id.to_string(),
                                name: name.to_string(),
                                summary,
                                detail,
                                status: ToolStatus::Running,
                                diff,
                                output: None,
                            };

                            // Group tool continuations without mutating a completed verdict.
                            let (msg_idx, block_idx) = if parsed.messages.last().is_some_and(|m| {
                                m.role == MessageRole::Assistant
                                    && (m.text.is_empty()
                                        || parsed.non_final_assistant_ids.contains(&m.id))
                            }) {
                                let idx = parsed.messages.len() - 1;
                                let msg = &mut parsed.messages[idx];
                                let b_idx = msg.blocks.len();
                                msg.blocks.push(tool_block);
                                if !msg_todos.is_empty() {
                                    msg.todos = msg_todos;
                                }
                                (idx, b_idx)
                            } else {
                                let idx = parsed.messages.len();
                                parsed.messages.push(ChatMessage {
                                    id: format!("codex-{}", line.start_offset),
                                    role: MessageRole::Assistant,
                                    text: String::new(),
                                    timestamp_ms,
                                    blocks: vec![tool_block],
                                    todos: msg_todos,
                                    source_byte_range: Some((line.start_offset, line.end_offset)),
                                    ..Default::default()
                                });
                                (idx, 0)
                            };

                            if name == "request_user_input" {
                                let qs = args
                                    .get("questions")
                                    .map(parse_prompt_questions)
                                    .unwrap_or_default();
                                if !qs.is_empty() {
                                    pending_questions.push(PendingCodexQuestion {
                                        call_id: call_id.to_string(),
                                        msg_idx,
                                        block_idx,
                                        questions: qs,
                                    });
                                }
                            }

                            open_tools.insert(
                                call_id.to_string(),
                                OpenCodexTool {
                                    msg_idx,
                                    block_idx,
                                    raw_input_detail: raw_detail,
                                },
                            );
                            parsed.tail_activity = TailActivity::Working;
                        }
                        "function_call_output"
                        | "custom_tool_call_output"
                        | "local_shell_call_output" => {
                            let Some(call_id) = payload
                                .get("call_id")
                                .or_else(|| payload.get("id"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            else {
                                continue;
                            };
                            completed_tool_ids.insert(call_id.to_string());
                            let output_val = payload.get("output").unwrap_or(&Value::Null);
                            let output_text =
                                cap_chars(&tool_text(output_val), MAX_TOOL_DETAIL_CHARS);
                            let failed = codex_tool_failed(payload, &output_text);
                            let status = if failed {
                                ToolStatus::Error
                            } else {
                                ToolStatus::Completed
                            };

                            if let Some(tref) = open_tools.remove(call_id) {
                                if let Some(msg) = parsed.messages.get_mut(tref.msg_idx)
                                    && let Some(MessageBlock::ToolUse {
                                        detail,
                                        status: blk_status,
                                        output,
                                        ..
                                    }) = msg.blocks.get_mut(tref.block_idx)
                                {
                                    *blk_status = status;
                                    *output = if output_text.is_empty() {
                                        None
                                    } else {
                                        Some(output_text.clone())
                                    };
                                    *detail =
                                        combine_tool_detail(&tref.raw_input_detail, &output_text);
                                }
                            } else {
                                parsed.messages.push(ChatMessage {
                                    id: format!("tool-result-{call_id}"),
                                    role: MessageRole::Tool,
                                    text: String::new(),
                                    timestamp_ms,
                                    blocks: vec![MessageBlock::ToolUse {
                                        call_id: call_id.to_string(),
                                        name: String::new(),
                                        summary: String::new(),
                                        detail: output_text.clone(),
                                        status,
                                        diff: None,
                                        output: if output_text.is_empty() {
                                            None
                                        } else {
                                            Some(output_text)
                                        },
                                    }],
                                    source_byte_range: Some((line.start_offset, line.end_offset)),
                                    ..Default::default()
                                });
                            }
                            parsed.tail_activity = TailActivity::Working;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if parsed.tail_activity != TailActivity::Idle
            && let Some(pq) = pending_questions
                .into_iter()
                .rev()
                .find(|pq| !completed_tool_ids.contains(&pq.call_id))
            && pq.msg_idx + 1 == parsed.messages.len()
        {
            if let Some(msg) = parsed.messages.get_mut(pq.msg_idx) {
                let prompt_block = MessageBlock::QuestionPrompt {
                    prompt_id: pq.call_id.clone(),
                    provider: "codex".to_string(),
                    questions: pq.questions,
                };
                if pq.block_idx < msg.blocks.len() {
                    msg.blocks[pq.block_idx] = prompt_block;
                } else {
                    msg.blocks.push(prompt_block);
                }
            }
            open_tools.remove(&pq.call_id);
            parsed.has_pending_question = true;
            parsed.tail_activity = TailActivity::AwaitingUserInput;
        } else if !open_tools.is_empty() && parsed.tail_activity != TailActivity::Idle {
            parsed.tail_activity = TailActivity::Working;
        }

        populate_last_assistant_fields(&mut parsed);
        parsed
    }
}

/// The `reasoning` payload's own words: its summary parts, else its content parts.
fn reasoning_text(payload: &Value) -> String {
    let joined = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| {
                        part.get("text")
                            .and_then(Value::as_str)
                            .or_else(|| part.as_str())
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    let summary = joined("summary");
    if summary.trim().is_empty() {
        joined("content")
    } else {
        summary
    }
}

/// Adds a card with no request/response pair to the assistant message that owns this stretch of
/// work, starting one when the previous message already carried a verdict.
fn push_codex_tool_block(
    parsed: &mut ParsedSlice,
    block: MessageBlock,
    timestamp_ms: Option<i64>,
    line: &LineSlice<'_>,
) {
    let continues = parsed.messages.last().is_some_and(|message| {
        message.role == MessageRole::Assistant
            && (message.text.is_empty() || parsed.non_final_assistant_ids.contains(&message.id))
    });
    if continues {
        if let Some(message) = parsed.messages.last_mut() {
            message.blocks.push(block);
        }
        return;
    }
    parsed.messages.push(ChatMessage {
        id: format!("codex-{}", line.start_offset),
        role: MessageRole::Assistant,
        text: String::new(),
        timestamp_ms,
        blocks: vec![block],
        source_byte_range: Some((line.start_offset, line.end_offset)),
        ..Default::default()
    });
}

/// The `session_index.jsonl` files a Codex transcript could be renamed through, nearest first.
fn codex_index_candidates(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for ancestor in path.ancestors() {
        if ancestor.file_name().and_then(|name| name.to_str()) == Some(".codex") {
            out.push(ancestor.join("session_index.jsonl"));
        }
    }
    if let Ok(home) = std::env::var("CODEX_HOME")
        && !home.trim().is_empty()
    {
        out.push(PathBuf::from(home.trim()).join("session_index.jsonl"));
    }
    out
}
