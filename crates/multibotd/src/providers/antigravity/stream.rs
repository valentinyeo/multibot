use super::*;

#[derive(Debug, Clone)]
struct AgyToolDraft {
    raw_input_detail: String,
    diff: Option<DiffBlock>,
}

#[derive(Debug, Clone)]
pub enum AgyStreamOutput {
    Init {
        conversation_id: Option<String>,
        model: Option<String>,
    },
    UserAccepted {
        text: Option<String>,
    },
    AssistantMessage(ChatMessage),
    ToolStarted {
        call_id: String,
        name: String,
        summary: String,
        detail: String,
        diff: Option<DiffBlock>,
        todos: Vec<TodoItem>,
    },
    ToolFinished {
        call_id: String,
        status: ToolStatus,
        output: String,
        detail: String,
        diff: Option<DiffBlock>,
    },
    TurnEnded {
        status: String,
        fallback_message: Option<ChatMessage>,
    },
}

/// Reusable stateful accumulator for `agy --output-format stream-json` NDJSON events.
/// Used by both `AntigravityProvider::parse_slice` and `process.rs` live stdout streaming.
#[derive(Debug, Default)]
pub struct AgyStreamAccumulator {
    pub conversation_id: Option<String>,
    pub model: Option<String>,
    text_by_step: HashMap<i64, String>,
    emitted_text_in_turn: bool,
    open_tools: HashMap<String, AgyToolDraft>,
}

impl AgyStreamAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed_value(
        &mut self,
        val: &Value,
        timestamp_ms: Option<i64>,
        byte_range: Option<(u64, u64)>,
    ) -> Vec<AgyStreamOutput> {
        let mut events = Vec::new();
        let Some(event_name) = val.get("event").and_then(Value::as_str) else {
            return events;
        };

        match event_name {
            "init" => {
                if let Some(cid) = val
                    .get("conversation_id")
                    .or_else(|| val.get("init").and_then(|i| i.get("conversation_id")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    self.conversation_id = Some(cid.to_string());
                }
                if let Some(m) = val
                    .get("model")
                    .or_else(|| val.get("init").and_then(|i| i.get("model")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    self.model = Some(cap_chars(m.trim(), 128));
                }
                events.push(AgyStreamOutput::Init {
                    conversation_id: self.conversation_id.clone(),
                    model: self.model.clone(),
                });
            }
            "step_update" => {
                let u = val.get("step_update").unwrap_or(val);
                if let Some(cid) = u
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    self.conversation_id = Some(cid.to_string());
                }
                let step_type = u.get("step_type").and_then(Value::as_str).unwrap_or("");
                let state = u.get("state").and_then(Value::as_str).unwrap_or("");
                let step_index = u.get("step_index").and_then(Value::as_i64).unwrap_or(0);
                let is_terminal = matches!(state, "DONE" | "ERROR" | "CANCELED");

                match step_type {
                    "user_input" => {
                        let text = u
                            .get("text")
                            .or_else(|| u.get("content"))
                            .and_then(Value::as_str)
                            .map(|s| {
                                strip_base64_in_str(&strip_system_reminders(s))
                                    .trim()
                                    .to_string()
                            })
                            .filter(|s| !s.is_empty());
                        events.push(AgyStreamOutput::UserAccepted { text });
                    }
                    "agent_response" => {
                        if let Some(delta) = u.get("text_delta").and_then(Value::as_str) {
                            let buf = self.text_by_step.entry(step_index).or_default();
                            buf.push_str(delta);
                            if !delta.is_empty() {
                                self.emitted_text_in_turn = true;
                            }
                        }
                        if is_terminal && let Some(raw_text) = self.text_by_step.remove(&step_index)
                        {
                            let cleaned = strip_base64_in_str(&strip_system_reminders(&raw_text))
                                .trim()
                                .to_string();
                            if !cleaned.is_empty() {
                                let mut blocks = vec![MessageBlock::Text {
                                    text: cleaned.clone(),
                                }];
                                blocks.extend(extract_image_blocks(&cleaned));
                                events.push(AgyStreamOutput::AssistantMessage(ChatMessage {
                                    id: format!("agy-{step_index}"),
                                    role: MessageRole::Assistant,
                                    text: cleaned,
                                    timestamp_ms,
                                    blocks,
                                    source_byte_range: byte_range,
                                    ..Default::default()
                                }));
                            }
                        }
                    }
                    "tool" => {
                        let call_id = format!("agy-tool-{step_index}");
                        let info = u.get("tool_info").unwrap_or(&Value::Null);
                        let tool_name = u
                            .get("tool_name")
                            .or_else(|| info.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let params = info.get("parameters").unwrap_or(&Value::Null);

                        if !self.open_tools.contains_key(&call_id) {
                            let mut summary = format_tool_summary(tool_name, params);
                            let raw_detail = tool_text(params);
                            let detail = cap_chars(&raw_detail, MAX_TOOL_DETAIL_CHARS);
                            let diff = extract_agy_tool_diff(tool_name, params);
                            if let Some(ref d) = diff {
                                summary = append_diff_counts_to_summary(&summary, d);
                            }
                            let todos = extract_agy_todos(tool_name, params);
                            self.open_tools.insert(
                                call_id.clone(),
                                AgyToolDraft {
                                    raw_input_detail: raw_detail,
                                    diff: diff.clone(),
                                },
                            );
                            events.push(AgyStreamOutput::ToolStarted {
                                call_id: call_id.clone(),
                                name: tool_name.to_string(),
                                summary,
                                detail,
                                diff,
                                todos,
                            });
                        }

                        if is_terminal {
                            let failed = state != "DONE"
                                || info.get("is_error").and_then(Value::as_bool) == Some(true);
                            let out_val = info
                                .get("output")
                                .or_else(|| info.get("error"))
                                .unwrap_or(&Value::Null);
                            let output = cap_chars(&tool_text(out_val), MAX_TOOL_DETAIL_CHARS);
                            let draft = self.open_tools.remove(&call_id);
                            let detail = match &draft {
                                Some(d) => combine_tool_detail(&d.raw_input_detail, &output),
                                None => output.clone(),
                            };
                            let status = if failed {
                                ToolStatus::Error
                            } else {
                                ToolStatus::Completed
                            };
                            events.push(AgyStreamOutput::ToolFinished {
                                call_id,
                                status,
                                output,
                                detail,
                                diff: draft.and_then(|d| d.diff),
                            });
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                let r = val.get("result").unwrap_or(val);
                if let Some(cid) = r
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    self.conversation_id = Some(cid.to_string());
                }
                let fallback_message = if !self.emitted_text_in_turn {
                    r.get("response")
                        .and_then(Value::as_str)
                        .map(|s| {
                            strip_base64_in_str(&strip_system_reminders(s))
                                .trim()
                                .to_string()
                        })
                        .filter(|s| !s.is_empty())
                        .map(|text| {
                            let mut blocks = vec![MessageBlock::Text { text: text.clone() }];
                            blocks.extend(extract_image_blocks(&text));
                            ChatMessage {
                                id: "agy-result".to_string(),
                                role: MessageRole::Assistant,
                                text,
                                timestamp_ms,
                                blocks,
                                source_byte_range: byte_range,
                                ..Default::default()
                            }
                        })
                } else {
                    None
                };

                let finished_reason = r
                    .get("finished_reason")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let status_raw = r.get("status").and_then(Value::as_str).unwrap_or("");
                let status = if finished_reason.eq_ignore_ascii_case("interrupted") {
                    "interrupted".to_string()
                } else if status_raw.eq_ignore_ascii_case("SUCCESS") {
                    "completed".to_string()
                } else {
                    "failed".to_string()
                };

                // Reset per-turn buffers
                self.text_by_step.clear();
                self.emitted_text_in_turn = false;
                self.open_tools.clear();

                events.push(AgyStreamOutput::TurnEnded {
                    status,
                    fallback_message,
                });
            }
            _ => {}
        }
        events
    }

    /// Flushes any non-empty buffered `agent_response` text at EOF of a static slice.
    pub fn flush_pending_text(&mut self) -> Vec<ChatMessage> {
        let mut keys: Vec<i64> = self.text_by_step.keys().copied().collect();
        keys.sort_unstable();
        let mut out = Vec::new();
        for k in keys {
            if let Some(raw) = self.text_by_step.remove(&k) {
                let cleaned = strip_base64_in_str(&strip_system_reminders(&raw))
                    .trim()
                    .to_string();
                if !cleaned.is_empty() {
                    let mut blocks = vec![MessageBlock::Text {
                        text: cleaned.clone(),
                    }];
                    blocks.extend(extract_image_blocks(&cleaned));
                    out.push(ChatMessage {
                        id: format!("agy-{k}"),
                        role: MessageRole::Assistant,
                        text: cleaned,
                        blocks,
                        ..Default::default()
                    });
                }
            }
        }
        out
    }
}
