use super::*;

/// Open tool calls kept across turns. A background command reports completion turns later.
const MAX_OPEN_ACP_TOOLS: usize = 256;

#[derive(Debug, Clone)]
struct AcpToolDraft {
    input_detail: String,
    diff: Option<DiffBlock>,
    /// The turn was cancelled while this call was open, so it may never report an end.
    cancelled: bool,
}

/// Turns `agy acp` `session/update` notifications into the `AgyStreamOutput` events the
/// stream-json reader produces, so both transports share one history writer.
///
/// `agent_message_chunk` text arrives in pieces and is buffered until any other update, a
/// prompt response, or the end of the stream. Thought chunks are not part of the transcript.
#[derive(Debug, Default)]
pub struct AgyAcpAccumulator {
    text: String,
    messages: u64,
    open_tools: HashMap<String, AcpToolDraft>,
}

impl AgyAcpAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the `update` object of one `session/update` notification.
    pub fn feed_update(
        &mut self,
        update: &Value,
        timestamp_ms: Option<i64>,
    ) -> Vec<AgyStreamOutput> {
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind == "agent_message_chunk" {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                self.text.push_str(text);
            }
            return Vec::new();
        }
        let mut events: Vec<_> = self.flush(timestamp_ms).into_iter().collect();
        if matches!(kind, "tool_call" | "tool_call_update") {
            self.feed_tool(update, &mut events);
        }
        events
    }

    /// A tool call started and has not reported completion. Once the agent writes its reply
    /// past one, that call is background work.
    pub fn has_open_tools(&self) -> bool {
        !self.open_tools.is_empty()
    }

    /// Whether a tool call may still be running after its turn ended.
    pub fn has_background_work(&self) -> bool {
        self.open_tools.values().any(|tool| !tool.cancelled)
    }

    /// The reply text buffered so far, as one assistant message.
    pub fn flush(&mut self, timestamp_ms: Option<i64>) -> Option<AgyStreamOutput> {
        let raw = std::mem::take(&mut self.text);
        let cleaned = strip_base64_in_str(&strip_system_reminders(&raw))
            .trim()
            .to_string();
        if cleaned.is_empty() {
            return None;
        }
        self.messages += 1;
        let mut blocks = vec![MessageBlock::Text {
            text: cleaned.clone(),
        }];
        blocks.extend(extract_image_blocks(&cleaned));
        Some(AgyStreamOutput::AssistantMessage(ChatMessage {
            id: format!("agy-acp-{}", self.messages),
            role: MessageRole::Assistant,
            text: cleaned,
            timestamp_ms,
            blocks,
            ..Default::default()
        }))
    }

    /// Ends one `session/prompt` turn. `stop_reason` is `None` when the prompt failed.
    ///
    /// Open tool calls stay open: a background command started in this turn reports its
    /// completion during a later one.
    pub fn finish_turn(
        &mut self,
        stop_reason: Option<&str>,
        timestamp_ms: Option<i64>,
    ) -> Vec<AgyStreamOutput> {
        let mut events: Vec<_> = self.flush(timestamp_ms).into_iter().collect();
        if stop_reason == Some("cancelled") {
            for tool in self.open_tools.values_mut() {
                tool.cancelled = true;
            }
        }
        let status = match stop_reason {
            None => "failed",
            Some("cancelled") => "interrupted",
            Some("refusal") => "failed",
            Some(_) => "completed",
        };
        events.push(AgyStreamOutput::TurnEnded {
            status: status.to_string(),
            fallback_message: None,
        });
        events
    }

    fn feed_tool(&mut self, update: &Value, events: &mut Vec<AgyStreamOutput>) {
        let Some(call_id) = update
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
        else {
            return;
        };
        let name = update
            .get("name")
            .or_else(|| update.get("kind"))
            .and_then(Value::as_str)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or("tool");
        let params = update
            .get("rawInput")
            .or_else(|| update.get("args"))
            .unwrap_or(&Value::Null);
        if !self.open_tools.contains_key(call_id) {
            let mut summary = format_tool_summary(name, params);
            if summary.trim().is_empty()
                && let Some(title) = update.get("title").and_then(Value::as_str)
            {
                summary = cap_chars(title, MAX_TOOL_SUMMARY_CHARS);
            }
            let input_detail = tool_text(params);
            let diff = extract_agy_tool_diff(name, params);
            if let Some(d) = &diff {
                summary = append_diff_counts_to_summary(&summary, d);
            }
            if self.open_tools.len() >= MAX_OPEN_ACP_TOOLS {
                self.open_tools.clear();
            }
            self.open_tools.insert(
                call_id.to_string(),
                AcpToolDraft {
                    input_detail: input_detail.clone(),
                    diff: diff.clone(),
                    cancelled: false,
                },
            );
            events.push(AgyStreamOutput::ToolStarted {
                call_id: call_id.to_string(),
                name: name.to_string(),
                summary,
                detail: cap_chars(&input_detail, MAX_TOOL_DETAIL_CHARS),
                diff,
                todos: extract_agy_todos(name, params),
            });
        }
        let status = match update.get("status").and_then(Value::as_str) {
            Some("completed") => ToolStatus::Completed,
            Some("failed") => ToolStatus::Error,
            _ => return,
        };
        let output = cap_chars(&acp_tool_output(update), MAX_TOOL_DETAIL_CHARS);
        let draft = self.open_tools.remove(call_id);
        let detail = match &draft {
            Some(d) => combine_tool_detail(&d.input_detail, &output),
            None => output.clone(),
        };
        events.push(AgyStreamOutput::ToolFinished {
            call_id: call_id.to_string(),
            status,
            output,
            detail,
            diff: draft.and_then(|d| d.diff),
        });
    }
}

/// `rawOutput.output` when `agy` sends it, else the text of the ACP `content` blocks.
fn acp_tool_output(update: &Value) -> String {
    if let Some(raw) = update.get("rawOutput").filter(|v| !v.is_null()) {
        return match raw.get("output").and_then(Value::as_str) {
            Some(text) => text.to_string(),
            None => tool_text(raw),
        };
    }
    update
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| {
                    b.pointer("/content/text")
                        .or_else(|| b.get("text"))
                        .and_then(Value::as_str)
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(line: &str) -> Value {
        serde_json::from_str::<Value>(line).unwrap()["params"]["update"].clone()
    }

    /// Recorded from `agy acp` 1.5.20: a background command, its reply, then the completion
    /// the agent reports during the next turn.
    const TOOL_CALL: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"36c680a6-e01f-4e78-89bf-298c8e08f84f","update":{"sessionUpdate":"tool_call","toolCallId":"call_1","name":"run_command","args":{"CommandLine":"sleep 25; echo bgdone","WaitMsBeforeAsync":500,"toolSummary":"Run sleep command in background"},"status":"in_progress","kind":"execute","title":"sleep 25; echo bgdone","rawInput":{"CommandLine":"sleep 25; echo bgdone","WaitMsBeforeAsync":500,"toolSummary":"Run sleep command in background"}}}}"#;
    const CHUNK_STARTED: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"36c680a6-e01f-4e78-89bf-298c8e08f84f","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"started"}}}}"#;
    const USAGE: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"36c680a6-e01f-4e78-89bf-298c8e08f84f","update":{"sessionUpdate":"usage_update","used":23533,"size":1048576}}}"#;
    const TOOL_DONE: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"36c680a6-e01f-4e78-89bf-298c8e08f84f","update":{"sessionUpdate":"tool_call_update","toolCallId":"call_1","name":"run_command","status":"completed","kind":"execute","title":"sleep 25; echo bgdone","rawOutput":{"output":"Command exited with code 0.\n\nCommand output:\nbgdone\n","exit_code":0}}}}"#;
    const THOUGHT: &str = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"36c680a6-e01f-4e78-89bf-298c8e08f84f","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Thinking about it"}}}}"#;

    #[test]
    fn chunks_become_one_message_at_the_next_update() {
        let mut acc = AgyAcpAccumulator::new();
        assert!(acc.feed_update(&update(THOUGHT), Some(1)).is_empty());
        assert!(acc.feed_update(&update(CHUNK_STARTED), Some(2)).is_empty());
        let chunk_two = CHUNK_STARTED.replace("\"started\"", "\" now\"");
        assert!(acc.feed_update(&update(&chunk_two), Some(3)).is_empty());
        let events = acc.feed_update(&update(USAGE), Some(4));
        let [AgyStreamOutput::AssistantMessage(msg)] = events.as_slice() else {
            panic!("expected one message, got {events:?}");
        };
        assert_eq!(msg.text, "started now");
        assert_eq!(msg.timestamp_ms, Some(4));
        assert!(acc.feed_update(&update(USAGE), Some(5)).is_empty());
    }

    #[test]
    fn background_tool_stays_open_across_turns_and_finishes_later() {
        let mut acc = AgyAcpAccumulator::new();
        let started = acc.feed_update(&update(TOOL_CALL), Some(1));
        let [AgyStreamOutput::ToolStarted { call_id, name, .. }] = started.as_slice() else {
            panic!("expected a tool start, got {started:?}");
        };
        assert_eq!(call_id, "call_1");
        assert_eq!(name, "run_command");
        assert!(acc.has_open_tools());
        acc.feed_update(&update(CHUNK_STARTED), Some(2));
        let ended = acc.finish_turn(Some("end_turn"), Some(3));
        assert!(matches!(&ended[0], AgyStreamOutput::AssistantMessage(m) if m.text == "started"));
        assert!(
            matches!(&ended[1], AgyStreamOutput::TurnEnded { status, .. } if status == "completed")
        );
        assert!(acc.has_background_work());
        let finished = acc.feed_update(&update(TOOL_DONE), Some(4));
        let [
            AgyStreamOutput::ToolFinished {
                call_id,
                status,
                output,
                detail,
                ..
            },
        ] = finished.as_slice()
        else {
            panic!("expected a tool finish, got {finished:?}");
        };
        assert_eq!(call_id, "call_1");
        assert!(!acc.has_open_tools());
        assert_eq!(*status, ToolStatus::Completed);
        assert!(output.contains("bgdone"));
        assert!(detail.contains("sleep 25"), "{detail}");
    }

    #[test]
    fn a_cancelled_tool_is_not_background_work_but_a_later_one_is() {
        let mut acc = AgyAcpAccumulator::new();
        acc.feed_update(&update(TOOL_CALL), Some(1));
        acc.finish_turn(Some("cancelled"), Some(2));
        assert!(!acc.has_background_work());
        acc.feed_update(&update(&TOOL_CALL.replace("call_1", "call_2")), Some(3));
        acc.finish_turn(Some("end_turn"), Some(4));
        assert!(acc.has_background_work());
    }

    #[test]
    fn update_for_an_unknown_tool_still_starts_and_finishes_it() {
        let mut acc = AgyAcpAccumulator::new();
        let failed = TOOL_DONE.replace("\"completed\"", "\"failed\"");
        let events = acc.feed_update(&update(&failed), None);
        assert!(matches!(&events[0], AgyStreamOutput::ToolStarted { .. }));
        assert!(matches!(
            &events[1],
            AgyStreamOutput::ToolFinished {
                status: ToolStatus::Error,
                ..
            }
        ));
    }

    #[test]
    fn stop_reasons_map_to_turn_status() {
        for (reason, want) in [
            (Some("end_turn"), "completed"),
            (Some("max_tokens"), "completed"),
            (Some("cancelled"), "interrupted"),
            (Some("refusal"), "failed"),
            (None, "failed"),
        ] {
            let events = AgyAcpAccumulator::new().finish_turn(reason, None);
            assert!(
                matches!(&events[..], [AgyStreamOutput::TurnEnded { status, .. }] if status == want),
                "{reason:?}: {events:?}"
            );
        }
    }
}
