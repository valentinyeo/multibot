use super::*;

#[derive(Default)]
pub(super) struct HarnessOutputSummary {
    pub wrote_reply: bool,
    pub last_error: Option<String>,
    pub final_reply: Option<String>,
}

pub(super) async fn read_harness_output(
    stdout: tokio::process::ChildStdout,
    home: &Path,
    session_id: &str,
    sink: &Path,
    owned: bool,
    agent: AgentKind,
) -> HarnessOutputSummary {
    let mut summary = HarnessOutputSummary::default();
    let mut turn_failed = false;
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut oversized = false;
    while let Ok(bytes) = reader.fill_buf().await {
        if bytes.is_empty() {
            break;
        }
        let count = bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        let complete = bytes[count - 1] == b'\n';
        if !oversized && line.len() + count <= crate::providers::MAX_HISTORY_LINE_BYTES {
            line.extend_from_slice(&bytes[..count]);
        } else {
            oversized = true;
            line.clear();
        }
        reader.consume(count);
        if !complete {
            continue;
        }
        if !oversized {
            let raw = String::from_utf8_lossy(&line);
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&strip_base64_cow(&raw)) {
                let kind = value.get("type").and_then(serde_json::Value::as_str);
                if let Some(text) = rooms::final_text(&value) {
                    summary.final_reply = Some(text.chars().take(64 * 1024 + 1).collect());
                }
                if !turn_failed && let Some(error) = output_error(&value) {
                    summary.last_error = Some(error);
                }
                if agent == AgentKind::Codex {
                    if let Some(native) = value.get("thread_id").and_then(serde_json::Value::as_str)
                    {
                        let _ = MetadataStore::update(home, |meta| {
                            if let Some(entry) = meta.sessions.get_mut(session_id) {
                                entry.native_session_id = Some(native.to_string());
                            }
                        });
                    }
                    let error = match kind {
                        Some("turn.failed") => value.pointer("/error/message"),
                        Some("error") if !turn_failed => value.get("message"),
                        _ => None,
                    };
                    if let Some(message) = error
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                    {
                        summary.last_error = Some(message.chars().take(2048).collect());
                        turn_failed |= kind == Some("turn.failed");
                    }
                    // `codex exec --json` reports the same work `codex app-server` does, in a
                    // flatter shape. Mirroring it keeps the fallback chat as legible as the host.
                    if owned {
                        match kind {
                            Some("item.completed") => {
                                if let Some(item) = value.get("item") {
                                    summary.wrote_reply |=
                                        mirror_codex_exec_item(sink, item).is_some();
                                }
                            }
                            Some("turn.completed") => {
                                if let Some(usage) = value.get("usage") {
                                    mirror_codex_exec_usage(sink, usage);
                                }
                                codex_app_server::mirror_turn_end(sink, "completed");
                            }
                            Some("turn.failed") => {
                                codex_app_server::mirror_turn_end(sink, "failed");
                            }
                            _ => {}
                        }
                    }
                }

                if kind == Some("system")
                    && value.get("subtype").and_then(serde_json::Value::as_str) == Some("init")
                    && let Some(native) =
                        value.get("session_id").and_then(serde_json::Value::as_str)
                {
                    let _ = MetadataStore::update(home, |meta| {
                        if let Some(entry) = meta.sessions.get_mut(session_id) {
                            entry.native_session_id = Some(native.to_string());
                        }
                    });
                }
                // Cursor also writes its native transcript. Never mirror into that file.
                if owned && matches!(kind, Some("assistant" | "result" | "system")) {
                    let _ = append_history_record(sink, &value);
                }
            }
        }
        line.clear();
        oversized = false;
    }
    summary
}

pub(super) async fn read_bounded_line(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
) -> bool {
    line.clear();
    let mut consumed = false;
    loop {
        let Ok(bytes) = reader.fill_buf().await else {
            return consumed;
        };
        if bytes.is_empty() {
            return consumed;
        }
        let count = bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        let complete = bytes[count - 1] == b'\n';
        // Transcript events can be large; error details are capped separately.
        let remaining = crate::providers::MAX_HISTORY_LINE_BYTES.saturating_sub(line.len());
        line.extend_from_slice(&bytes[..count.min(remaining)]);
        reader.consume(count);
        consumed = true;
        if complete {
            return true;
        }
    }
}

pub(super) fn output_error(value: &serde_json::Value) -> Option<String> {
    let kind = value
        .get("type")
        .or_else(|| value.get("event"))
        .and_then(|v| v.as_str());
    let message = value
        .pointer("/message/errorMessage")
        .or_else(|| value.pointer("/result/error/message"))
        .or_else(|| value.pointer("/result/error").filter(|v| v.is_string()))
        .or_else(|| value.pointer("/error/message"))
        .or_else(|| value.get("error").filter(|v| v.is_string()))
        .or_else(|| {
            if value.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
                value.get("result")
            } else if matches!(kind, Some("error" | "turn.failed")) {
                value.get("message")
            } else {
                None
            }
        });
    message
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.chars().take(2048).collect())
}

pub(super) async fn read_codex_stderr(stderr: tokio::process::ChildStderr) -> Option<String> {
    read_error_output(stderr).await
}

pub(super) async fn read_error_output(
    mut output: impl tokio::io::AsyncRead + Unpin,
) -> Option<String> {
    use tokio::io::AsyncReadExt;
    const LIMIT: usize = 16 * 1024;
    let mut tail = Vec::with_capacity(LIMIT);
    let mut chunk = [0; 4096];
    while let Ok(count) = output.read(&mut chunk).await {
        if count == 0 {
            break;
        }
        let excess = (tail.len() + count).saturating_sub(LIMIT);
        tail.drain(..excess);
        tail.extend_from_slice(&chunk[..count]);
    }
    let text = String::from_utf8_lossy(&tail);
    if let Some(line) = text
        .lines()
        .rev()
        .find(|line| super::watchdog::classify_auth_or_quota_failure(line).is_some())
    {
        return Some(line.chars().take(2048).collect());
    }
    for line in text.lines().rev() {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(line)
            && let Some(error) = output_error(&value)
        {
            return Some(error);
        }
    }
    text.lines()
        .map(str::trim)
        .rfind(|s| !s.is_empty() && !s.starts_with("Reading additional input from stdin"))
        .map(|s| s.chars().take(2048).collect())
}

pub(super) fn append_agy_user_row(
    history_path: &Path,
    session_id: &str,
    cwd: Option<&str>,
    text: &str,
    seq: u64,
) -> Result<()> {
    let ts = now_ms();
    let rec = json!({
        "type": "multibot_history",
        "session_id": session_id,
        "cwd": cwd,
        "row": {
            "id": format!("user-{ts}-{seq}"),
            "role": "user",
            "text": text,
            "timestamp_ms": ts,
        }
    });
    append_history_record(history_path, &rec)
}

/// Writes the user's turn in the shape a native Codex rollout uses for it.
pub(super) fn append_codex_user_row(history_path: &Path, text: &str) -> Result<()> {
    append_history_record(
        history_path,
        &json!({
            "timestamp": codex_app_server::codex_rfc3339_now(),
            "type":"response_item", "payload":{
            "type":"message", "role":"user",
            "content":[{"type":"input_text", "text":text}]}}),
    )
}

/// Mirrors one completed `codex exec --json` item through the same writer `codex app-server`
/// uses, so both paths render identical cards. Returns an assistant message's text.
fn mirror_codex_exec_item(sink: &Path, item: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
    if kind == "todo_list" {
        let plan: Vec<Value> = item
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|step| {
                        let text = step.get("text").and_then(Value::as_str)?.trim();
                        if text.is_empty() {
                            return None;
                        }
                        let status = if step.get("completed").and_then(Value::as_bool) == Some(true)
                        {
                            "completed"
                        } else {
                            "pending"
                        };
                        Some(json!({"step": text, "status": status}))
                    })
                    .collect()
            })
            .unwrap_or_default();
        codex_app_server::mirror_plan(sink, &json!({"plan": plan}));
        return None;
    }
    let thread_item = match kind {
        "agent_message" => json!({"id": id, "type": "agentMessage", "text": text("text")}),
        "reasoning" => json!({"id": id, "type": "reasoning",
            "summary": [{"type": "summary_text", "text": text("text")}]}),
        "command_execution" => json!({"id": id, "type": "commandExecution",
            "command": text("command"), "cwd": item.get("cwd"),
            "aggregatedOutput": text("aggregated_output"),
            "exitCode": item.get("exit_code")}),
        "file_change" => json!({"id": id, "type": "fileChange",
            "status": text("status"), "changes": item.get("changes")}),
        "mcp_tool_call" => json!({"id": id, "type": "mcpToolCall",
            "server": text("server"), "tool": text("tool"),
            "arguments": item.get("arguments"), "result": item.get("result"),
            "error": item.get("error")}),
        "web_search" => json!({"id": id, "type": "webSearch", "query": text("query")}),
        _ => return None,
    };
    let params = json!({"item": thread_item});
    // `codex exec` only reports a completed item, while the app-server host opens a tool
    // call before it closes it. Emit the opening row here so the card is not left blank.
    if matches!(kind, "command_execution" | "mcp_tool_call") {
        let _ = codex_app_server::mirror_item(sink, &params, true);
    }
    codex_app_server::mirror_item(sink, &params, false)
}

/// Mirrors `turn.completed` usage as the live context-window bar reads it.
fn mirror_codex_exec_usage(sink: &Path, usage: &serde_json::Value) {
    let count = |key: &str| {
        usage
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    let input = count("input_tokens");
    let output = count("output_tokens");
    let total = Some(count("total_tokens"))
        .filter(|total| *total > 0)
        .unwrap_or(input + output);
    // `codex exec` reports snake_case usage, while the live context-window bar reads the
    // app-server's camelCase shape, so rename here instead of teaching it two spellings.
    let breakdown = json!({
        "inputTokens": input,
        "cachedInputTokens": count("cached_input_tokens"),
        "outputTokens": output,
        "reasoningOutputTokens": count("reasoning_output_tokens"),
        "totalTokens": total,
    });
    let mut token_usage = json!({"total": breakdown, "last": breakdown});
    if let Some(window) = usage
        .get("model_context_window")
        .or_else(|| usage.get("modelContextWindow"))
    {
        token_usage["modelContextWindow"] = window.clone();
    }
    codex_app_server::mirror_token_usage(sink, &json!({"tokenUsage": token_usage}));
}

/// What one decoded `AgyStreamOutput` event says about the turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgyTurnSignal {
    /// The assistant finished answering. The desktop spinner can stop here.
    pub response_finished: bool,
    /// `agy` emitted `event == "result"`, so it is back at its stdin reader.
    pub result_emitted: bool,
}

impl AgyTurnSignal {
    fn response() -> Self {
        Self {
            response_finished: true,
            result_emitted: false,
        }
    }

    fn result() -> Self {
        Self {
            response_finished: true,
            result_emitted: true,
        }
    }
}

/// Applies one decoded `AgyStreamOutput` event to daemon-owned `~/.multibot/history/`
/// and `~/.multibot/metadata.json`.
///
/// A completed `agent_response` step only means the reply text landed; `agy` can still be
/// waiting on background tasks. `event == "result"` is the only signal that the CLI is back at
/// its stdin reader, so only `result_emitted` may open the live queue for the next prompt.
pub fn apply_agy_stream_output(
    home: &Path,
    session_id: &str,
    history_path: &Path,
    out: AgyStreamOutput,
    seq: u64,
) -> AgyTurnSignal {
    let ts = now_ms();
    if let AgyStreamOutput::Init {
        conversation_id: Some(ref cid),
        ..
    } = out
    {
        let _ = MetadataStore::update(home, |meta| {
            let entry = meta.sessions.entry(session_id.to_string()).or_default();
            entry.native_session_id = Some(cid.clone());
            entry.updated_at_ms = ts;
        });
    }
    let native = crate::providers::antigravity::resolve_transcript(home, session_id, history_path);
    if native != history_path {
        let _ = MetadataStore::update(home, |meta| {
            let entry = meta.sessions.entry(session_id.to_string()).or_default();
            if entry.source_path.as_deref() != native.to_str() {
                entry.source_path = Some(native.to_string_lossy().into_owned());
                let _ = append_history_record(
                    history_path,
                    &json!({"type":"multibot_meta", "session_id":session_id,
                "conversation_id": meta.get(session_id).and_then(|m| m.native_session_id.as_deref())}),
                );
            }
        });
    }
    // Native transcripts belong to the CLI. Mirroring stdout there duplicates its replies.
    if (!matches!(out, AgyStreamOutput::Init { .. }) && native != history_path)
        || !history_path.starts_with(home.join(".multibot/history"))
    {
        return match out {
            AgyStreamOutput::AssistantMessage(_) => AgyTurnSignal::response(),
            AgyStreamOutput::TurnEnded { .. } => AgyTurnSignal::result(),
            _ => AgyTurnSignal::default(),
        };
    }
    match out {
        AgyStreamOutput::Init {
            conversation_id,
            model,
        } => {
            let _ = append_history_record(
                history_path,
                &json!({
                    "type": "multibot_meta",
                    "session_id": session_id,
                    "agent": "antigravity",
                    "conversation_id": conversation_id,
                    "model": model,
                }),
            );
            AgyTurnSignal::default()
        }
        AgyStreamOutput::UserAccepted { .. } => AgyTurnSignal::default(),
        AgyStreamOutput::AssistantMessage(msg) => {
            let _ = append_history_record(
                history_path,
                &json!({
                    "type": "multibot_history",
                    "session_id": session_id,
                    "row": {
                        "id": format!("{}-{seq}", msg.id),
                        "role": "assistant",
                        "text": msg.text,
                        "timestamp_ms": msg.timestamp_ms.unwrap_or(ts),
                    }
                }),
            );
            AgyTurnSignal::response()
        }
        AgyStreamOutput::ToolStarted {
            call_id,
            name,
            summary,
            detail,
            diff,
            todos,
        } => {
            let _ = append_history_record(
                history_path,
                &json!({
                    "type": "multibot_history",
                    "session_id": session_id,
                    "row": {
                        "id": call_id,
                        "call_id": call_id,
                        "role": "tool",
                        "name": name,
                        "summary": summary,
                        "detail": detail,
                        "status": "running",
                        "diff": diff,
                        "todos": todos,
                        "timestamp_ms": ts,
                    }
                }),
            );
            AgyTurnSignal::default()
        }
        AgyStreamOutput::ToolFinished {
            call_id,
            status,
            output,
            detail,
            ..
        } => {
            let status_str = match status {
                ToolStatus::Running => "running",
                ToolStatus::Completed => "completed",
                ToolStatus::Error => "error",
            };
            let _ = append_history_record(
                history_path,
                &json!({
                    "type": "multibot_history",
                    "session_id": session_id,
                    "row": {
                        "id": call_id,
                        "call_id": call_id,
                        "role": "tool_result",
                        "status": status_str,
                        "output": output,
                        "detail": detail,
                        "timestamp_ms": ts,
                    }
                }),
            );
            AgyTurnSignal::default()
        }
        AgyStreamOutput::TurnEnded {
            status,
            fallback_message,
        } => {
            if let Some(msg) = fallback_message {
                let _ = append_history_record(
                    history_path,
                    &json!({
                        "type": "multibot_history",
                        "session_id": session_id,
                        "row": {
                            "id": format!("{}-{seq}", msg.id),
                            "role": "assistant",
                            "text": msg.text,
                            "timestamp_ms": msg.timestamp_ms.unwrap_or(ts),
                        }
                    }),
                );
            }
            let _ = append_history_record(
                history_path,
                &json!({
                    "type": "multibot_turn_end",
                    "status": status,
                    "timestamp_ms": ts,
                }),
            );
            AgyTurnSignal::result()
        }
    }
}
