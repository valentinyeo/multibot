use super::*;

/// Prefix Antigravity writes when a Stop hook rejected the model's draft reply.
const STOP_HOOK_BLOCKED_PREFIX: &str = "Stop hook blocked termination:";

impl AntigravityProvider {
    pub(super) fn parse_records(&self, lines: &[LineSlice<'_>]) -> ParsedSlice {
        let mut parsed = ParsedSlice::default();
        let mut stream_acc = AgyStreamAccumulator::new();
        let mut open_tools: HashMap<String, (usize, usize, String)> = HashMap::new();
        let mut native_open_tools: VecDeque<(usize, usize)> = VecDeque::new();
        let mut native_open_thinking: Vec<(usize, usize)> = Vec::new();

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
            let byte_range = Some((line.start_offset, line.end_offset));
            let top_type = val.get("type").and_then(Value::as_str).unwrap_or("");
            let generic = top_type.eq_ignore_ascii_case("GENERIC");
            let content = val.get("content").and_then(Value::as_str).unwrap_or("");
            let human_request = has_top_level_user_request(content);
            let background_wake = !human_request
                && (top_type.eq_ignore_ascii_case("SYSTEM_MESSAGE")
                    || (top_type.eq_ignore_ascii_case("USER_INPUT")
                        && (val
                            .get("source")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.to_ascii_uppercase().starts_with("SYSTEM"))
                            || (content.contains("<SYSTEM_MESSAGE>")
                                && native_user_text(content).is_empty()))));
            if generic || top_type.eq_ignore_ascii_case("CHECKPOINT") || background_wake {
                if generic {
                    parsed.record_other_turn();
                } else if background_wake && content.contains(STOP_HOOK_BLOCKED_PREFIX) {
                    parsed.record_stop_hook_block();
                }
                let content = val.get("content").unwrap_or(&Value::Null);
                if top_type.eq_ignore_ascii_case("SYSTEM_MESSAGE")
                    || top_type.eq_ignore_ascii_case("USER_INPUT")
                {
                    parsed.last_background_trigger = Some(parsed.messages.len());
                }
                let detail = native_activity_detail(content);
                let status = if generic
                    && (val.get("is_error").and_then(Value::as_bool) == Some(true)
                        || val
                            .get("status")
                            .and_then(Value::as_str)
                            .is_some_and(|s| matches!(s, "ERROR" | "FAILED"))
                        || val
                            .get("error")
                            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false)))
                {
                    ToolStatus::Error
                } else {
                    ToolStatus::Completed
                };
                let call_id = val
                    .get("tool_call_id")
                    .or_else(|| val.get("call_id"))
                    .and_then(Value::as_str);
                let pending = if generic {
                    let index = if let Some(call_id) = call_id {
                        native_open_tools.iter().position(|(msg, block)| {
                            matches!(&parsed.messages[*msg].blocks[*block],
                                MessageBlock::ToolUse { call_id: id, .. } if id == call_id)
                        })
                    } else {
                        (!native_open_tools.is_empty()).then_some(0)
                    };
                    index.and_then(|index| native_open_tools.remove(index))
                } else {
                    None
                };
                if let Some((msg, block)) = pending {
                    if let MessageBlock::ToolUse {
                        status: tool_status,
                        output,
                        ..
                    } = &mut parsed.messages[msg].blocks[block]
                    {
                        *tool_status = status;
                        *output = Some(detail);
                    }
                    let range = &mut parsed.messages[msg].source_byte_range;
                    if let Some((_, end)) = range {
                        *end = line.end_offset;
                    }
                } else {
                    let name = if generic {
                        "Activity"
                    } else if top_type.eq_ignore_ascii_case("CHECKPOINT") {
                        "Checkpoint"
                    } else {
                        "System"
                    };
                    parsed.messages.push(ChatMessage {
                        id: format!("agy-native-activity-{}", line.start_offset),
                        role: MessageRole::Assistant,
                        text: String::new(),
                        timestamp_ms: parse_row_timestamp(&val),
                        blocks: vec![MessageBlock::ToolUse {
                            call_id: format!("agy-native-activity-{}", line.start_offset),
                            name: name.to_string(),
                            summary: native_activity_summary(&detail),
                            detail: if generic {
                                String::new()
                            } else {
                                detail.clone()
                            },
                            status,
                            diff: None,
                            output: generic.then_some(detail),
                        }],
                        source_byte_range: byte_range,
                        ..Default::default()
                    });
                }
                continue;
            }

            // 1. Daemon-owned metadata header
            if top_type == "multibot_meta" {
                parsed.tail_activity = TailActivity::Idle;
                if let Some(sid) = val
                    .get("session_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parsed.session_id_hint = Some(sid.to_string());
                }
                if let Some(cwd) = val
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parsed.cwd = Some(cwd.to_string());
                }
                if let Some(title) = val
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parsed.title_hint = Some(truncate_title(title, 64));
                }
                if let Some(model) = val
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parsed.model = Some(cap_chars(model.trim(), 128));
                }
                continue;
            }

            // 2. Turn end marker
            if top_type == "multibot_turn_end" {
                parsed.tail_activity = TailActivity::Idle;
                continue;
            }

            // 3. Daemon-owned history rows (plus read-only legacy multiprompt_history)
            if top_type == "multibot_history" || top_type == "multiprompt_history" {
                if let Some(sid) = val
                    .get("session_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parsed.session_id_hint = Some(sid.to_string());
                }
                if let Some(cwd) = val
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parsed.cwd = Some(cwd.to_string());
                }
                let Some(row) = val.get("row") else {
                    continue;
                };
                let role_str = row.get("role").and_then(Value::as_str).unwrap_or("");
                let ts = parse_row_timestamp(row);
                let row_id = row
                    .get("id")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| format!("agy-{}", line.start_offset));

                match role_str {
                    "user" => {
                        let text = row
                            .get("text")
                            .or_else(|| row.get("content"))
                            .map(extract_text_content)
                            .unwrap_or_default();
                        let text = strip_base64_in_str(&strip_system_reminders(&text))
                            .trim()
                            .to_string();
                        if !text.is_empty() {
                            let mut blocks = vec![MessageBlock::Text { text: text.clone() }];
                            blocks.extend(extract_image_blocks(&text));
                            parsed.record_other_turn();
                            parsed.messages.push(ChatMessage {
                                id: row_id,
                                role: MessageRole::User,
                                text,
                                timestamp_ms: ts,
                                blocks,
                                source_byte_range: byte_range,
                                ..Default::default()
                            });
                            parsed.tail_activity = TailActivity::Working;
                        }
                    }
                    "assistant" => {
                        let text = row
                            .get("text")
                            .or_else(|| row.get("content"))
                            .map(extract_text_content)
                            .unwrap_or_default();
                        let text = strip_base64_in_str(&strip_system_reminders(&text))
                            .trim()
                            .to_string();
                        let todos = parse_row_todos(row);
                        if !todos.is_empty() {
                            parsed.todos = todos.clone();
                        }
                        if !text.is_empty() || !todos.is_empty() {
                            let mut blocks = Vec::new();
                            if !text.is_empty() {
                                blocks.push(MessageBlock::Text { text: text.clone() });
                                blocks.extend(extract_image_blocks(&text));
                                parsed.record_final_reply();
                            }
                            parsed.messages.push(ChatMessage {
                                id: row_id,
                                role: MessageRole::Assistant,
                                text,
                                timestamp_ms: ts,
                                blocks,
                                todos,
                                source_byte_range: byte_range,
                                ..Default::default()
                            });
                            parsed.tail_activity = TailActivity::Idle;
                        }
                    }
                    "tool" => {
                        parsed.record_other_turn();
                        let call_id = row
                            .get("call_id")
                            .or_else(|| row.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or(&row_id)
                            .to_string();
                        let name = row.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let summary = row
                            .get("summary")
                            .and_then(Value::as_str)
                            .map(|s| {
                                cap_chars(
                                    &collapse_whitespace(&strip_base64_in_str(s)),
                                    MAX_TOOL_SUMMARY_CHARS,
                                )
                            })
                            .unwrap_or_else(|| {
                                format_tool_summary(name, row.get("input").unwrap_or(&Value::Null))
                            });
                        let raw_detail = row
                            .get("detail")
                            .and_then(Value::as_str)
                            .map(strip_base64_in_str)
                            .unwrap_or_else(|| tool_text(row.get("input").unwrap_or(&Value::Null)));
                        let detail = cap_chars(&raw_detail, MAX_TOOL_DETAIL_CHARS);
                        let status = row
                            .get("status")
                            .and_then(Value::as_str)
                            .map(parse_tool_status_str)
                            .unwrap_or(ToolStatus::Running);
                        let diff: Option<DiffBlock> = row
                            .get("diff")
                            .and_then(|d| serde_json::from_value::<DiffBlock>(d.clone()).ok())
                            .map(|mut d| {
                                let extra = d.lines.len().saturating_sub(MAX_DIFF_LINES) as u32;
                                d.truncated_lines = d.truncated_lines.saturating_add(extra);
                                d.lines = d
                                    .lines
                                    .into_iter()
                                    .take(MAX_DIFF_LINES)
                                    .map(|l| strip_base64_in_str(&l))
                                    .collect();
                                d
                            });
                        let output = row
                            .get("output")
                            .and_then(Value::as_str)
                            .map(|s| cap_chars(&strip_base64_in_str(s), MAX_TOOL_DETAIL_CHARS));
                        let todos = parse_row_todos(row);
                        if !todos.is_empty() {
                            parsed.todos = todos.clone();
                        }

                        let block = MessageBlock::ToolUse {
                            call_id: call_id.clone(),
                            name: name.to_string(),
                            summary,
                            detail,
                            status,
                            diff,
                            output,
                        };
                        let (msg_idx, blk_idx) = if parsed.messages.last().is_some_and(|m| {
                            m.role == MessageRole::Assistant
                                && (m.text.is_empty()
                                    || parsed.non_final_assistant_ids.contains(&m.id))
                        }) {
                            let idx = parsed.messages.len() - 1;
                            let b_idx = parsed.messages[idx].blocks.len();
                            parsed.messages[idx].blocks.push(block);
                            if !todos.is_empty() {
                                parsed.messages[idx].todos = todos;
                            }
                            (idx, b_idx)
                        } else {
                            let idx = parsed.messages.len();
                            parsed.messages.push(ChatMessage {
                                id: row_id,
                                role: MessageRole::Assistant,
                                text: String::new(),
                                timestamp_ms: ts,
                                blocks: vec![block],
                                todos,
                                source_byte_range: byte_range,
                                ..Default::default()
                            });
                            (idx, 0)
                        };
                        if status == ToolStatus::Running {
                            open_tools.insert(call_id, (msg_idx, blk_idx, raw_detail));
                        }
                        parsed.tail_activity = TailActivity::Working;
                    }
                    "tool_result" => {
                        parsed.record_other_turn();
                        let call_id = row
                            .get("call_id")
                            .or_else(|| row.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or(&row_id)
                            .to_string();
                        let status = row
                            .get("status")
                            .and_then(Value::as_str)
                            .map(parse_tool_status_str)
                            .unwrap_or(ToolStatus::Completed);
                        let output = row
                            .get("output")
                            .or_else(|| row.get("detail"))
                            .map(tool_text)
                            .map(|s| cap_chars(&s, MAX_TOOL_DETAIL_CHARS))
                            .unwrap_or_default();

                        if let Some((msg_idx, blk_idx, orig_input)) = open_tools.remove(&call_id) {
                            if let Some(msg) = parsed.messages.get_mut(msg_idx)
                                && let Some(MessageBlock::ToolUse {
                                    status: blk_status,
                                    detail,
                                    output: blk_out,
                                    ..
                                }) = msg.blocks.get_mut(blk_idx)
                            {
                                *blk_status = status;
                                *blk_out = if output.is_empty() {
                                    None
                                } else {
                                    Some(output.clone())
                                };
                                *detail = combine_tool_detail(&orig_input, &output);
                            }
                        } else {
                            parsed.messages.push(ChatMessage {
                                id: format!("tool-result-{call_id}"),
                                role: MessageRole::Tool,
                                text: String::new(),
                                timestamp_ms: ts,
                                blocks: vec![MessageBlock::ToolUse {
                                    call_id,
                                    name: String::new(),
                                    summary: String::new(),
                                    detail: output.clone(),
                                    status,
                                    diff: None,
                                    output: if output.is_empty() {
                                        None
                                    } else {
                                        Some(output)
                                    },
                                }],
                                source_byte_range: byte_range,
                                ..Default::default()
                            });
                        }
                    }
                    _ => {}
                }
                continue;
            }

            // 4. Raw `agy` stream-json events
            if val.get("event").and_then(Value::as_str).is_some() {
                let ts = parse_row_timestamp(&val);
                for ev in stream_acc.feed_value(&val, ts, byte_range) {
                    match ev {
                        AgyStreamOutput::Init {
                            conversation_id,
                            model,
                        } => {
                            if parsed.session_id_hint.is_none()
                                && let Some(cid) = conversation_id
                            {
                                parsed.session_id_hint = Some(cid);
                            }
                            if let Some(m) = model {
                                parsed.model = Some(m);
                            }
                        }
                        AgyStreamOutput::UserAccepted { text } => {
                            parsed.record_other_turn();
                            if let Some(t) = text {
                                if parsed.title_hint.is_none()
                                    && let Some(first) =
                                        t.lines().map(str::trim).find(|l| !l.is_empty())
                                {
                                    parsed.title_hint = Some(truncate_title(first, 64));
                                }
                                let mut blocks = vec![MessageBlock::Text { text: t.clone() }];
                                blocks.extend(extract_image_blocks(&t));
                                parsed.messages.push(ChatMessage {
                                    id: format!("agy-user-{}", line.start_offset),
                                    role: MessageRole::User,
                                    text: t,
                                    timestamp_ms: ts,
                                    blocks,
                                    source_byte_range: byte_range,
                                    ..Default::default()
                                });
                            }
                            parsed.tail_activity = TailActivity::Working;
                        }
                        AgyStreamOutput::AssistantMessage(msg) => {
                            parsed.record_final_reply();
                            parsed.messages.push(msg);
                            parsed.tail_activity = TailActivity::Idle;
                        }
                        AgyStreamOutput::ToolStarted {
                            call_id,
                            name,
                            summary,
                            detail,
                            diff,
                            todos,
                        } => {
                            parsed.record_other_turn();
                            if !todos.is_empty() {
                                parsed.todos = todos.clone();
                            }
                            let block = MessageBlock::ToolUse {
                                call_id: call_id.clone(),
                                name,
                                summary,
                                detail: detail.clone(),
                                status: ToolStatus::Running,
                                diff,
                                output: None,
                            };
                            let (msg_idx, blk_idx) = if parsed.messages.last().is_some_and(|m| {
                                m.role == MessageRole::Assistant
                                    && (m.text.is_empty()
                                        || parsed.non_final_assistant_ids.contains(&m.id))
                            }) {
                                let idx = parsed.messages.len() - 1;
                                let b_idx = parsed.messages[idx].blocks.len();
                                parsed.messages[idx].blocks.push(block);
                                if !todos.is_empty() {
                                    parsed.messages[idx].todos = todos;
                                }
                                (idx, b_idx)
                            } else {
                                let idx = parsed.messages.len();
                                parsed.messages.push(ChatMessage {
                                    id: format!("agy-{}", line.start_offset),
                                    role: MessageRole::Assistant,
                                    text: String::new(),
                                    timestamp_ms: ts,
                                    blocks: vec![block],
                                    todos,
                                    source_byte_range: byte_range,
                                    ..Default::default()
                                });
                                (idx, 0)
                            };
                            open_tools.insert(call_id, (msg_idx, blk_idx, detail));
                            parsed.tail_activity = TailActivity::Working;
                        }
                        AgyStreamOutput::ToolFinished {
                            call_id,
                            status,
                            output,
                            detail,
                            diff,
                        } => {
                            parsed.record_other_turn();
                            if let Some((msg_idx, blk_idx, _)) = open_tools.remove(&call_id)
                                && let Some(msg) = parsed.messages.get_mut(msg_idx)
                                && let Some(MessageBlock::ToolUse {
                                    status: blk_status,
                                    output: blk_out,
                                    detail: blk_detail,
                                    diff: blk_diff,
                                    ..
                                }) = msg.blocks.get_mut(blk_idx)
                            {
                                *blk_status = status;
                                *blk_out = if output.is_empty() {
                                    None
                                } else {
                                    Some(output)
                                };
                                *blk_detail = detail;
                                if diff.is_some() {
                                    *blk_diff = diff;
                                }
                            }
                        }
                        AgyStreamOutput::TurnEnded {
                            fallback_message, ..
                        } => {
                            if let Some(msg) = fallback_message {
                                parsed.record_final_reply();
                                parsed.messages.push(msg);
                            }
                            parsed.tail_activity = TailActivity::Idle;
                        }
                    }
                }
                continue;
            }

            // 5. Native `agy` brain transcript rows
            //    (`brain/<uuid>/.system_generated/logs/transcript.jsonl`). `agy --conversation`
            //    appends to this file itself, so the daemon only has to read it.
            if top_type.eq_ignore_ascii_case("USER_INPUT")
                || top_type.eq_ignore_ascii_case("PLANNER_RESPONSE")
                || (top_type.eq_ignore_ascii_case("SYSTEM_MESSAGE") && human_request)
            {
                let is_user = !top_type.eq_ignore_ascii_case("PLANNER_RESPONSE");
                let raw_text = val
                    .get("content")
                    .and_then(Value::as_str)
                    .map(|s| {
                        if is_user {
                            native_user_text(s)
                        } else {
                            s.to_string()
                        }
                    })
                    .unwrap_or_default();
                let text = strip_base64_in_str(&strip_system_reminders(&raw_text))
                    .trim()
                    .to_string();
                let ts = parse_row_timestamp(&val).or_else(|| {
                    val.get("created_at")
                        .and_then(Value::as_str)
                        .and_then(parse_iso_ms)
                });
                if let Some(m) = val
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parsed.model = Some(cap_chars(m.trim(), 128));
                }
                let has_tools = val
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .is_some_and(|calls| !calls.is_empty());
                let completed = val
                    .get("status")
                    .and_then(Value::as_str)
                    .is_none_or(|s| matches!(s, "DONE" | "ERROR" | "CANCELED"));
                parsed.tail_activity = if is_user || has_tools || text.is_empty() || !completed {
                    TailActivity::Working
                } else {
                    TailActivity::Idle
                };
                if !is_user && completed && !has_tools && !text.is_empty() {
                    for (msg, block) in native_open_tools
                        .drain(..)
                        .chain(native_open_thinking.drain(..))
                    {
                        if let MessageBlock::ToolUse { status, .. } =
                            &mut parsed.messages[msg].blocks[block]
                        {
                            *status = ToolStatus::Completed;
                        }
                    }
                }
                let mut blocks = Vec::new();
                if !is_user {
                    if let Some(thinking) = val
                        .get("thinking")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        if !completed {
                            native_open_thinking.push((parsed.messages.len(), blocks.len()));
                        }
                        blocks.push(MessageBlock::ToolUse {
                            call_id: format!("agy-native-thinking-{}", line.start_offset),
                            name: "Thinking".to_string(),
                            summary: native_activity_summary(thinking),
                            detail: native_activity_detail(&val["thinking"]),
                            status: if completed {
                                ToolStatus::Completed
                            } else {
                                ToolStatus::Running
                            },
                            diff: None,
                            output: None,
                        });
                    }
                    if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                        for (index, call) in calls.iter().enumerate() {
                            let name = cap_chars(
                                call.get("name").and_then(Value::as_str).unwrap_or("Tool"),
                                128,
                            );
                            let args = call.get("args").unwrap_or(&Value::Null);
                            native_open_tools.push_back((parsed.messages.len(), blocks.len()));
                            blocks.push(MessageBlock::ToolUse {
                                call_id: call
                                    .get("id")
                                    .or_else(|| call.get("call_id"))
                                    .and_then(Value::as_str)
                                    .map(|s| cap_chars(s, 128))
                                    .unwrap_or_else(|| {
                                        format!("agy-native-tool-{}-{index}", line.start_offset)
                                    }),
                                summary: native_tool_summary(&name, args),
                                name,
                                detail: native_activity_detail(args),
                                status: ToolStatus::Running,
                                diff: None,
                                output: None,
                            });
                        }
                    }
                }
                if !text.is_empty() {
                    if is_user && parsed.title_hint.is_none() {
                        parsed.title_hint = text
                            .lines()
                            .map(str::trim)
                            .find(|s| !s.is_empty())
                            .map(|s| truncate_title(s, 64));
                    }
                    blocks.push(MessageBlock::Text { text: text.clone() });
                    blocks.extend(extract_image_blocks(&text));
                }
                if !blocks.is_empty() {
                    // A failed or cancelled row is not a rewrite, so it must not replace the answer.
                    let succeeded = val
                        .get("status")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s == "DONE");
                    if is_user || has_tools || (!text.is_empty() && !succeeded) {
                        parsed.record_other_turn();
                    } else if !text.is_empty() {
                        parsed.record_final_reply();
                    }
                    if !is_user && (!completed || has_tools) {
                        parsed
                            .non_final_assistant_ids
                            .insert(format!("agy-native-{}", line.start_offset));
                    }
                    parsed.messages.push(ChatMessage {
                        id: format!("agy-native-{}", line.start_offset),
                        role: if is_user {
                            MessageRole::User
                        } else {
                            MessageRole::Assistant
                        },
                        text,
                        timestamp_ms: ts,
                        blocks,
                        source_byte_range: byte_range,
                        ..Default::default()
                    });
                }
                continue;
            }

            // 6. Generic JSONL fallback (compatible with arbitrary brain/sessions files)
            let Some(role_str) = val
                .get("role")
                .or_else(|| val.get("author"))
                .or_else(|| val.get("type"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let role = match role_str.to_ascii_lowercase().as_str() {
                "user" | "human" | "user_message" => MessageRole::User,
                "assistant" | "model" | "agent" | "assistant_message" => MessageRole::Assistant,
                _ => continue,
            };
            let text = val
                .get("text")
                .or_else(|| val.get("content"))
                .or_else(|| val.get("message"))
                .map(extract_text_content)
                .unwrap_or_default();
            let text = strip_base64_in_str(&strip_system_reminders(&text))
                .trim()
                .to_string();
            if text.is_empty() {
                continue;
            }
            let ts = parse_row_timestamp(&val);
            let mut blocks = vec![MessageBlock::Text { text: text.clone() }];
            blocks.extend(extract_image_blocks(&text));
            if role == MessageRole::User {
                parsed.record_other_turn();
            } else {
                parsed.record_final_reply();
            }
            parsed.messages.push(ChatMessage {
                id: format!("agy-{}", line.start_offset),
                role,
                text,
                timestamp_ms: ts,
                blocks,
                source_byte_range: byte_range,
                ..Default::default()
            });
            parsed.tail_activity = match role {
                MessageRole::User => TailActivity::Working,
                _ => TailActivity::Idle,
            };
        }

        // Flush any unfinished streamed agent_response text at EOF
        for msg in stream_acc.flush_pending_text() {
            parsed.tail_activity = TailActivity::Working;
            parsed.non_final_assistant_ids.insert(msg.id.clone());
            parsed.record_other_turn();
            parsed.messages.push(msg);
        }

        if !open_tools.is_empty() && parsed.tail_activity != TailActivity::Idle {
            parsed.tail_activity = TailActivity::Working;
        }

        populate_last_assistant_fields(&mut parsed);
        parsed
    }
}
