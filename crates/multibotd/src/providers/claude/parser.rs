use super::*;

/// A `Stop` hook rejection: either the `isMeta` feedback turn or the blocking-error attachment.
fn is_claude_stop_hook_block(val: &Value) -> bool {
    match val.get("type").and_then(Value::as_str).unwrap_or("") {
        "user" => {
            val.get("isMeta").and_then(Value::as_bool) == Some(true)
                && val.get("isSidechain").and_then(Value::as_bool) != Some(true)
                && val
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .or_else(|| val.get("content"))
                    .is_some_and(|content| {
                        let text = extract_text_content(content);
                        let text = text.trim_start();
                        text.starts_with("Stop hook feedback:")
                            || text.starts_with("Stop hook blocking error")
                    })
        }
        "attachment" => {
            val.get("attachment")
                .filter(|a| a.get("type").and_then(Value::as_str) == Some("hook_blocking_error"))
                .and_then(|a| a.get("hookEvent"))
                .and_then(Value::as_str)
                == Some("Stop")
        }
        _ => false,
    }
}

impl ClaudeProvider {
    pub(in crate::providers) fn parse_records(
        &self,
        lines: &[LineSlice<'_>],
        mut normalize: impl FnMut(Value) -> Option<Value>,
    ) -> ParsedSlice {
        let mut parsed = ParsedSlice::default();
        let mut open_tools: HashMap<String, OpenToolRef> = HashMap::new();
        let mut completed_tool_ids: HashSet<String> = HashSet::new();
        let mut pending_questions: Vec<PendingQuestionRef> = Vec::new();
        let mut task_entries: Vec<TaskEntry> = Vec::new();
        let mut next_task_num: usize = 1;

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
            let Some(val) = normalize(val) else {
                continue;
            };
            if is_claude_stop_hook_block(&val) {
                parsed.record_stop_hook_block();
                // The block makes the agent continue; a later interrupt still sets Idle.
                parsed.tail_activity = TailActivity::Working;
                continue;
            }
            if is_filtered_claude_entry(&val) {
                continue;
            }

            parsed.effective_permission =
                crate::providers::claude_permissions::init_permission(&val)
                    .or(parsed.effective_permission);
            parsed.effort = crate::providers::reported_effort(
                val.get("effort")
                    .or_else(|| val.get("reasoning_effort"))
                    .and_then(Value::as_str),
            )
            .or(parsed.effort);
            if let Some(cwd) = val
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                parsed.cwd = Some(cwd.to_string());
            }
            if let Some(custom) = val
                .get("customTitle")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parsed.title_hint = Some(truncate_title(custom, 64));
            }

            let Some(kind) = val.get("type").and_then(Value::as_str) else {
                continue;
            };
            let timestamp_ms = val
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_iso_ms);
            let msg_id = val
                .get("uuid")
                .and_then(Value::as_str)
                .or_else(|| {
                    val.get("message")
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_str)
                })
                .map(String::from)
                .unwrap_or_else(|| format!("claude-{}", line.start_offset));

            match kind {
                "multibot_meta" | "system"
                    if kind == "multibot_meta"
                        || val.get("subtype").and_then(Value::as_str) == Some("init") =>
                {
                    if parsed.tail_activity == TailActivity::Unknown {
                        parsed.tail_activity = TailActivity::Idle;
                    }
                }
                "custom-title" => {
                    // Already captured customTitle above.
                }
                "attachment" => {
                    if val
                        .get("attachment")
                        .and_then(|a| a.get("type"))
                        .and_then(Value::as_str)
                        == Some("queued_command")
                        && let Some(prompt) = val
                            .get("attachment")
                            .and_then(|a| a.get("prompt"))
                            .and_then(Value::as_str)
                    {
                        match clean_claude_user_text(prompt) {
                            UserCleanOutcome::Drop { interrupted } => {
                                if interrupted {
                                    parsed.record_other_turn();
                                    parsed.tail_activity = TailActivity::Idle;
                                }
                            }
                            UserCleanOutcome::Keep { text, quoted_id } => {
                                let mut blocks = vec![MessageBlock::Text { text: text.clone() }];
                                blocks.extend(extract_image_blocks(&text));
                                parsed.record_other_turn();
                                parsed.messages.push(ChatMessage {
                                    id: msg_id,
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
                    }
                }
                "user" => {
                    let msg_obj = val.get("message").unwrap_or(&val);
                    let content = msg_obj.get("content").unwrap_or(&Value::Null);
                    let mut user_text_parts = Vec::new();
                    let mut user_image_blocks = Vec::new();
                    let mut had_tool_result = false;

                    match content {
                        Value::String(s) => user_text_parts.push(s.clone()),
                        Value::Array(parts) => {
                            for part in parts {
                                let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                                match ptype {
                                    "tool_result" => {
                                        had_tool_result = true;
                                        let Some(tool_use_id) = part
                                            .get("tool_use_id")
                                            .and_then(Value::as_str)
                                            .filter(|s| !s.is_empty())
                                        else {
                                            continue;
                                        };
                                        completed_tool_ids.insert(tool_use_id.to_string());
                                        let output_raw =
                                            part.get("content").unwrap_or(&Value::Null);
                                        let output_text = cap_chars(
                                            &tool_text(output_raw),
                                            MAX_TOOL_DETAIL_CHARS,
                                        );
                                        let is_error =
                                            part.get("is_error").and_then(Value::as_bool)
                                                == Some(true);
                                        let status = if is_error {
                                            ToolStatus::Error
                                        } else {
                                            ToolStatus::Completed
                                        };
                                        let result_diff = extract_claude_result_diff(&val);

                                        if let Some(tref) = open_tools.remove(tool_use_id) {
                                            if tref.is_task_create
                                                && let Some(ref internal_id) = tref.task_internal_id
                                                && let Some(returned_id) =
                                                    extract_task_id_from_output(&output_text)
                                                && let Some(entry) = task_entries
                                                    .iter_mut()
                                                    .find(|t| t.id == *internal_id)
                                            {
                                                entry.id = returned_id;
                                            }
                                            if let Some(msg) = parsed.messages.get_mut(tref.msg_idx)
                                                && let Some(MessageBlock::ToolUse {
                                                    name: blk_name,
                                                    summary,
                                                    detail,
                                                    status: blk_status,
                                                    diff,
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
                                                *detail = combine_tool_detail(
                                                    &tref.raw_input_detail,
                                                    &output_text,
                                                );
                                                let kind = blk_name
                                                    .rsplit('.')
                                                    .next()
                                                    .unwrap_or(blk_name)
                                                    .to_ascii_lowercase();
                                                if matches!(
                                                    kind.as_str(),
                                                    "edit"
                                                        | "multiedit"
                                                        | "write"
                                                        | "notebookedit"
                                                        | "edit_file"
                                                        | "write_file"
                                                ) && let Some(rd) = result_diff
                                                {
                                                    *summary =
                                                        append_diff_counts_to_summary(summary, &rd);
                                                    *diff = Some(rd);
                                                }
                                            }
                                        } else {
                                            // Orphan tool_result from an earlier page/delta
                                            parsed.messages.push(ChatMessage {
                                                id: format!("tool-result-{tool_use_id}"),
                                                role: MessageRole::Tool,
                                                text: String::new(),
                                                timestamp_ms,
                                                blocks: vec![MessageBlock::ToolUse {
                                                    call_id: tool_use_id.to_string(),
                                                    name: String::new(),
                                                    summary: String::new(),
                                                    detail: output_text.clone(),
                                                    status,
                                                    diff: result_diff,
                                                    output: if output_text.is_empty() {
                                                        None
                                                    } else {
                                                        Some(output_text)
                                                    },
                                                }],
                                                source_byte_range: Some((
                                                    line.start_offset,
                                                    line.end_offset,
                                                )),
                                                ..Default::default()
                                            });
                                        }
                                    }
                                    "text" | "input_text" | "output_text" => {
                                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                                            user_text_parts.push(t.to_string());
                                        }
                                    }
                                    "image" => match extract_image_part(part) {
                                        ClaudeImagePart::Block(img) => user_image_blocks.push(img),
                                        ClaudeImagePart::OmittedBase64 => {
                                            user_text_parts.push("[image omitted]".to_string());
                                        }
                                        ClaudeImagePart::None => {}
                                    },
                                    _ => {
                                        if let Some(s) = part.as_str() {
                                            user_text_parts.push(s.to_string());
                                        }
                                    }
                                }
                            }
                        }
                        Value::Object(map) => {
                            if let Some(t) = map.get("text").and_then(Value::as_str) {
                                user_text_parts.push(t.to_string());
                            }
                        }
                        _ => {}
                    }

                    if had_tool_result {
                        parsed.record_other_turn();
                    }
                    let joined_user = user_text_parts.join("\n");
                    if !joined_user.is_empty() || !user_image_blocks.is_empty() {
                        match clean_claude_user_text(&joined_user) {
                            UserCleanOutcome::Drop { interrupted } => {
                                if interrupted {
                                    parsed.record_other_turn();
                                    parsed.tail_activity = TailActivity::Idle;
                                } else if !user_image_blocks.is_empty() {
                                    parsed.record_other_turn();
                                    parsed.messages.push(ChatMessage {
                                        id: msg_id,
                                        role: MessageRole::User,
                                        text: String::new(),
                                        timestamp_ms,
                                        blocks: user_image_blocks,
                                        source_byte_range: Some((
                                            line.start_offset,
                                            line.end_offset,
                                        )),
                                        ..Default::default()
                                    });
                                    parsed.tail_activity = TailActivity::Working;
                                }
                            }
                            UserCleanOutcome::Keep { text, quoted_id } => {
                                let mut blocks = vec![MessageBlock::Text { text: text.clone() }];
                                blocks.extend(user_image_blocks);
                                blocks.extend(extract_image_blocks(&text));
                                parsed.record_other_turn();
                                parsed.messages.push(ChatMessage {
                                    id: msg_id,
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
                    } else if had_tool_result {
                        // Tool results fed back to assistant -> model is working on next step
                        parsed.tail_activity = TailActivity::Working;
                    }
                }
                "assistant" => {
                    let msg_obj = val.get("message").unwrap_or(&val);
                    let is_synthetic = msg_obj
                        .get("model")
                        .and_then(Value::as_str)
                        .is_some_and(is_synthetic_model);
                    let is_api_error =
                        val.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true);
                    if !is_synthetic
                        && let Some(m) = msg_obj
                            .get("model")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                    {
                        parsed.model = Some(format_claude_model(m));
                    }

                    if !is_synthetic && let Some(usage) = msg_obj.get("usage") {
                        if let Some(input) = usage.get("input_tokens").and_then(Value::as_u64) {
                            parsed.context_tokens = Some(
                                input
                                    .saturating_add(
                                        usage
                                            .get("cache_read_input_tokens")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0),
                                    )
                                    .saturating_add(
                                        usage
                                            .get("cache_creation_input_tokens")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0),
                                    ),
                            );
                        }
                        parsed.context_limit = usage
                            .get("context_window")
                            .and_then(Value::as_u64)
                            .filter(|n| *n > 0)
                            .or(parsed.context_limit);
                    }

                    let content = msg_obj.get("content").unwrap_or(&Value::Null);
                    let mut blocks: Vec<MessageBlock> = Vec::new();
                    let mut text_segments: Vec<String> = Vec::new();
                    let mut current_text = String::new();
                    let mut msg_todos: Vec<TodoItem> = Vec::new();
                    let mut had_tool_use = false;
                    let msg_idx = parsed.messages.len();

                    let flush_text =
                        |current: Cow<'_, str>,
                         blocks: &mut Vec<MessageBlock>,
                         segments: &mut Vec<String>| {
                            if current.is_empty() {
                                return;
                            }
                            let without_reminders = if current.contains("<system-reminder>") {
                                Cow::Owned(strip_system_reminders(&current))
                            } else {
                                current
                            };
                            let scrubbed = strip_base64_cow(&without_reminders);
                            let cleaned = scrubbed.trim();
                            if !cleaned.is_empty() {
                                let imgs = extract_image_blocks(cleaned);
                                blocks.push(MessageBlock::Text {
                                    text: cleaned.to_string(),
                                });
                                blocks.extend(imgs);
                                segments.push(cleaned.to_string());
                            }
                        };

                    match content {
                        Value::String(s) => {
                            flush_text(Cow::Borrowed(s), &mut blocks, &mut text_segments);
                        }
                        Value::Array(parts) => {
                            for part in parts {
                                let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                                match ptype {
                                    "text" | "input_text" | "output_text" => {
                                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                                            if !current_text.is_empty() {
                                                current_text.push('\n');
                                            }
                                            current_text.push_str(t);
                                        }
                                    }
                                    "thinking" | "redacted_thinking" => {
                                        // Intentionally omitted from visible chat transcript
                                    }
                                    "image" => match extract_image_part(part) {
                                        ClaudeImagePart::Block(img) => {
                                            flush_text(
                                                Cow::Owned(std::mem::take(&mut current_text)),
                                                &mut blocks,
                                                &mut text_segments,
                                            );
                                            blocks.push(img);
                                        }
                                        ClaudeImagePart::OmittedBase64 => {
                                            if !current_text.is_empty() {
                                                current_text.push('\n');
                                            }
                                            current_text.push_str("[image omitted]");
                                        }
                                        ClaudeImagePart::None => {}
                                    },
                                    "tool_use" => {
                                        flush_text(
                                            Cow::Owned(std::mem::take(&mut current_text)),
                                            &mut blocks,
                                            &mut text_segments,
                                        );
                                        let Some(call_id) = part
                                            .get("id")
                                            .and_then(Value::as_str)
                                            .filter(|s| !s.is_empty())
                                        else {
                                            continue;
                                        };
                                        had_tool_use = true;
                                        let name = part
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or("Tool");
                                        let input = part.get("input").unwrap_or(&Value::Null);

                                        let mut is_task_create = false;
                                        let mut task_internal_id = None;

                                        match name {
                                            "TodoWrite" => {
                                                if let Some(todos_arr) =
                                                    input.get("todos").and_then(Value::as_array)
                                                {
                                                    let new_todos: Vec<TodoItem> = todos_arr
                                                        .iter()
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
                                                                content: sanitize_todo_content(
                                                                    content,
                                                                ),
                                                                status,
                                                            })
                                                        })
                                                        .collect();
                                                    parsed.todos = new_todos.clone();
                                                    msg_todos = new_todos;
                                                }
                                            }
                                            "TaskCreate" => {
                                                if let Some(subj) = input
                                                    .get("subject")
                                                    .or_else(|| input.get("description"))
                                                    .and_then(Value::as_str)
                                                    .map(str::trim)
                                                    .filter(|s| !s.is_empty())
                                                {
                                                    let tid = next_task_num.to_string();
                                                    next_task_num += 1;
                                                    if task_entries.len() < MAX_TODOS {
                                                        task_entries.push(TaskEntry {
                                                            id: tid.clone(),
                                                            content: sanitize_todo_content(subj),
                                                            status: TodoStatus::Pending,
                                                        });
                                                    }
                                                    is_task_create = true;
                                                    task_internal_id = Some(tid);
                                                    parsed.todos =
                                                        task_entries_to_todos(&task_entries);
                                                    msg_todos = parsed.todos.clone();
                                                }
                                            }
                                            "TaskUpdate" => {
                                                if let Some(tid) =
                                                    input.get("taskId").and_then(|v| {
                                                        v.as_str().map(String::from).or_else(|| {
                                                            v.as_u64().map(|n| n.to_string())
                                                        })
                                                    })
                                                {
                                                    let status_str = input
                                                        .get("status")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("");
                                                    if status_str.eq_ignore_ascii_case("deleted") {
                                                        task_entries.retain(|t| t.id != tid);
                                                    } else if let Some(entry) = task_entries
                                                        .iter_mut()
                                                        .find(|t| t.id == tid)
                                                    {
                                                        if !status_str.is_empty() {
                                                            entry.status =
                                                                parse_todo_status(status_str);
                                                        }
                                                        if let Some(subj) = input
                                                            .get("subject")
                                                            .and_then(Value::as_str)
                                                            .map(str::trim)
                                                            .filter(|s| !s.is_empty())
                                                        {
                                                            entry.content =
                                                                sanitize_todo_content(subj);
                                                        }
                                                    }
                                                    parsed.todos =
                                                        task_entries_to_todos(&task_entries);
                                                    msg_todos = parsed.todos.clone();
                                                }
                                            }
                                            _ => {}
                                        }

                                        let mut summary = format_tool_summary(name, input);
                                        let raw_detail = tool_text(input);
                                        let detail = cap_chars(&raw_detail, MAX_TOOL_DETAIL_CHARS);
                                        let diff = extract_claude_input_diff(name, input);
                                        if let Some(ref d) = diff {
                                            summary = append_diff_counts_to_summary(&summary, d);
                                        }

                                        let block_idx = blocks.len();
                                        blocks.push(MessageBlock::ToolUse {
                                            call_id: call_id.to_string(),
                                            name: name.to_string(),
                                            summary,
                                            detail,
                                            status: ToolStatus::Running,
                                            diff,
                                            output: None,
                                        });

                                        if name == "AskUserQuestion" {
                                            let qs = input
                                                .get("questions")
                                                .map(parse_prompt_questions)
                                                .unwrap_or_default();
                                            if !qs.is_empty() {
                                                pending_questions.push(PendingQuestionRef {
                                                    call_id: call_id.to_string(),
                                                    msg_idx,
                                                    block_idx,
                                                    questions: qs,
                                                });
                                            }
                                        }

                                        open_tools.insert(
                                            call_id.to_string(),
                                            OpenToolRef {
                                                msg_idx,
                                                block_idx,
                                                raw_input_detail: raw_detail,
                                                is_task_create,
                                                task_internal_id,
                                            },
                                        );
                                    }
                                    _ => {
                                        if let Some(s) = part.as_str() {
                                            if !current_text.is_empty() {
                                                current_text.push('\n');
                                            }
                                            current_text.push_str(s);
                                        }
                                    }
                                }
                            }
                            flush_text(Cow::Owned(current_text), &mut blocks, &mut text_segments);
                        }
                        _ => {}
                    }

                    if is_synthetic
                        && !is_api_error
                        && !had_tool_use
                        && !blocks
                            .iter()
                            .any(|b| matches!(b, MessageBlock::Image { .. }))
                        && text_segments
                            .iter()
                            .all(|s| s.trim().eq_ignore_ascii_case("No response requested."))
                    {
                        parsed.tail_activity = TailActivity::Idle;
                        continue;
                    }

                    if !blocks.is_empty() {
                        if had_tool_use
                            || matches!(
                                msg_obj.get("stop_reason").and_then(Value::as_str),
                                Some(
                                    "tool_use"
                                        | "max_tokens"
                                        | "pause_turn"
                                        | "toolUse"
                                        | "length"
                                        | "aborted"
                                        | "error"
                                )
                            )
                        {
                            parsed.non_final_assistant_ids.insert(msg_id.clone());
                        }
                        let text = if text_segments.len() == 1 {
                            text_segments.pop().unwrap()
                        } else {
                            text_segments.join("\n\n")
                        };
                        let non_final = parsed.non_final_assistant_ids.contains(&msg_id);
                        // An API error is not a rewrite, so it must not replace the real answer.
                        if !non_final && !is_synthetic && !is_api_error && !text.is_empty() {
                            parsed.record_final_reply();
                        } else {
                            parsed.record_other_turn();
                        }
                        parsed.messages.push(ChatMessage {
                            id: msg_id,
                            role: MessageRole::Assistant,
                            text,
                            timestamp_ms,
                            blocks,
                            todos: msg_todos,
                            source_byte_range: Some((line.start_offset, line.end_offset)),
                            quoted_message_id: None,
                        });
                        parsed.tail_activity = if non_final {
                            TailActivity::Working
                        } else {
                            TailActivity::Idle
                        };
                    }
                }
                _ => {
                    // Ignore system, progress, summary, file-history-snapshot, queue-operation
                }
            }
        }

        // Emit QuestionPrompt ONLY for the latest uncompleted AskUserQuestion when it belongs
        // to the latest message and the turn was not interrupted.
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
                    provider: "claude".to_string(),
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
