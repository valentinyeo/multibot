use super::rpc::reply_frame;
use super::*;

/// How an approval answer leaves the daemon.
enum PermissionReply {
    /// Claude's `control_response` on the stream-json stdin it reads from boot.
    Claude {
        raw_input: serde_json::Value,
        permission_suggestions: Vec<serde_json::Value>,
    },
    /// A JSON-RPC answer to a `codex app-server` request.
    Codex {
        rpc_id: serde_json::Value,
        method: String,
        params: serde_json::Value,
    },
}

pub(super) struct PendingPermission {
    pub prompt: PermissionPrompt,
    reply: PermissionReply,
}

fn preview(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

fn text_field<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value.get(key).and_then(serde_json::Value::as_str).unwrap_or("")
}

/// The card id for one JSON-RPC request: a codex request may carry a string or a numeric id.
fn request_key(rpc_id: &serde_json::Value) -> String {
    match rpc_id {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Builds the card for one `codex app-server` request. Requests this daemon does not surface as
/// a prompt get no card, and are answered by the driver instead.
pub(super) fn parse_codex_permission_request(
    session_id: &str,
    rpc_id: &serde_json::Value,
    method: &str,
    params: &serde_json::Value,
    created_at_ms: i64,
) -> Option<PendingPermission> {
    let command_detail = || {
        serde_json::to_string(&json!({
            "cwd": text_field(params, "cwd"),
            "command_actions": params.get("commandActions"),
            "proposed_execpolicy_amendment": params.get("proposedExecpolicyAmendment"),
        }))
        .ok()
    };
    let (tool_name, summary, detail, can_allow_for_session) = match method {
        "item/commandExecution/requestApproval" | "execCommandApproval" => {
            let command = text_field(params, "command").trim();
            let summary = if command.is_empty() {
                "Run a command".to_string()
            } else {
                command.to_string()
            };
            ("Bash", summary, command_detail(), true)
        }
        "item/fileChange/requestApproval" | "applyPatchApproval" => {
            let summary = match params
                .get("grantRoot")
                .and_then(serde_json::Value::as_str)
                .filter(|root| !root.trim().is_empty())
            {
                Some(root) => format!("Apply file changes under {root}"),
                None => "Apply file changes".to_string(),
            };
            ("FileChange", summary, command_detail(), true)
        }
        "item/permissions/requestApproval" => {
            let summary = match params
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .filter(|reason| !reason.trim().is_empty())
            {
                Some(reason) => reason.to_string(),
                None => "Grant extra permissions".to_string(),
            };
            let detail = params
                .get("permissions")
                .and_then(|permissions| serde_json::to_string(permissions).ok());
            ("Permissions", summary, detail, true)
        }
        "item/tool/requestUserInput" => {
            let questions = params.get("questions").cloned().unwrap_or_default();
            let summary = questions
                .as_array()
                .and_then(|questions| {
                    questions.iter().find_map(|question| {
                        ["question", "header"]
                            .iter()
                            .find_map(|key| {
                                question
                                    .get(*key)
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::trim)
                                    .filter(|text| !text.is_empty())
                            })
                    })
                })
                .unwrap_or("Codex asked a question")
                .to_string();
            let detail = serde_json::to_string(&questions).ok();
            ("AskUserQuestion", summary, detail, false)
        }
        _ => return None,
    };
    Some(PendingPermission {
        prompt: PermissionPrompt {
            session_id: session_id.into(),
            request_id: request_key(rpc_id),
            agent: AgentKind::Codex,
            tool_name: tool_name.into(),
            summary: preview(&summary, 1024),
            detail: detail
                .filter(|detail| detail.trim() != summary.trim())
                .map(|detail| preview(&detail, 4096)),
            reason: params
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .map(|reason| preview(reason, 512)),
            can_allow_for_session,
            created_at_ms,
        },
        reply: PermissionReply::Codex {
            rpc_id: rpc_id.clone(),
            method: method.to_string(),
            params: params.clone(),
        },
    })
}

/// The result body Codex expects for each approval method.
pub(super) fn codex_approval_result(
    method: &str,
    decision: &PermissionDecision,
    params: &serde_json::Value,
) -> serde_json::Value {
    let word = |once: &'static str, session: &'static str, deny: &'static str| match decision {
        PermissionDecision::AllowOnce => once,
        PermissionDecision::AllowForSession => session,
        PermissionDecision::Deny { .. } => deny,
    };
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({ "decision": word("accept", "acceptForSession", "decline") })
        }
        // The first generation of the protocol answers with a different vocabulary.
        "execCommandApproval" | "applyPatchApproval" => {
            json!({ "decision": word("approved", "approved_for_session", "denied") })
        }
        "item/permissions/requestApproval" => {
            let granted = match decision {
                PermissionDecision::Deny { .. } => json!({}),
                _ => params
                    .get("permissions")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            };
            json!({ "permissions": granted })
        }
        // A question, not an approval. Multibot's card carries Allow or Deny, so the answer is
        // always a valid empty map: the tool gets an answer and never waits forever.
        "item/tool/requestUserInput" => json!({ "answers": {} }),
        _ => json!({}),
    }
}

pub(super) fn parse_claude_permission_request(
    session_id: &str,
    value: &serde_json::Value,
    created_at_ms: i64,
) -> Option<PendingPermission> {
    if value["type"] != "control_request" || value["request"]["subtype"] != "can_use_tool" {
        return None;
    }
    let request_id = value["request_id"].as_str().filter(|id| !id.is_empty())?;
    let request = &value["request"];
    let tool_name = request["tool_name"]
        .as_str()
        .filter(|name| !name.is_empty())?;
    let raw_input = request.get("input")?.clone();
    let detail = serde_json::to_string(&raw_input).ok()?;
    let summary = match tool_name {
        "Bash" => raw_input["command"].as_str(),
        "Edit" | "Write" | "Read" => raw_input["file_path"].as_str(),
        _ => None,
    }
    .unwrap_or(&detail);
    let suggestions = request["permission_suggestions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Some(PendingPermission {
        prompt: PermissionPrompt {
            session_id: session_id.into(),
            request_id: request_id.into(),
            agent: AgentKind::Claude,
            tool_name: tool_name.into(),
            summary: preview(summary, 1024),
            detail: (detail != summary).then(|| preview(&detail, 4096)),
            reason: request["decision_reason"]
                .as_str()
                .map(|reason| preview(reason, 512)),
            can_allow_for_session: !suggestions.is_empty(),
            created_at_ms,
        },
        reply: PermissionReply::Claude {
            raw_input,
            permission_suggestions: suggestions,
        },
    })
}

impl ProcessManager {
    pub(super) fn apply_claude_permission_policy(
        &self,
        state: &ProcessState,
        session: &mut SessionSummary,
    ) {
        if session.agent != AgentKind::Claude {
            return;
        }
        session.full_access_disabled |= state.claude_full_access_disabled;
        session.effective_permission = state
            .claude_effective_permissions
            .get(&session.id)
            .copied()
            .or(session.effective_permission);
        crate::providers::claude_permissions::populate(&self.home, session);
    }

    fn record_claude_init(
        &self,
        session_id: &str,
        pid: u32,
        requested_bypass: bool,
        value: &serde_json::Value,
    ) {
        if value["type"] != "system" || value["subtype"] != "init" {
            return;
        }
        let Some(mode) = value["permissionMode"].as_str() else {
            return;
        };
        let forced = requested_bypass && mode != "bypassPermissions";
        let Some(permission) = crate::providers::claude_permissions::permission_mode(mode)
            .or_else(|| forced.then_some(PermissionLevel::Auto))
        else {
            return;
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == pid && !p.interrupted)
            {
                return;
            }
            state.claude_full_access_disabled |= forced;
            state
                .claude_effective_permissions
                .insert(session_id.into(), permission);
        }
        self.publish_session_summary(session_id);
    }

    pub fn respond_permission(
        &self,
        session_id: &str,
        request_id: &str,
        decision: PermissionDecision,
    ) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let key = (session_id.to_string(), request_id.to_string());
        let pending = state
            .permissions
            .get(&key)
            .ok_or_else(|| anyhow!("Approval is no longer pending"))?;
        let tx = state
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .filter(|p| !p.interrupted)
            .and_then(|p| p.stdin_tx.as_ref())
            .ok_or_else(|| anyhow!("The agent is no longer accepting approval responses"))?;
        if matches!(decision, PermissionDecision::AllowForSession)
            && !pending.prompt.can_allow_for_session
        {
            return Err(anyhow!(
                "{} did not offer session approval for this action",
                pending.prompt.agent.label()
            ));
        }
        let wire = match &pending.reply {
            PermissionReply::Claude {
                raw_input,
                permission_suggestions,
            } => {
                let response = match decision {
                    PermissionDecision::AllowOnce => {
                        json!({"behavior":"allow", "updatedInput":raw_input})
                    }
                    PermissionDecision::AllowForSession => json!({"behavior":"allow",
                        "updatedInput":raw_input, "updatedPermissions":permission_suggestions}),
                    PermissionDecision::Deny { message } => json!({"behavior":"deny",
                        "message":message.unwrap_or_else(|| "Denied by user in Multibot".into())}),
                };
                serde_json::to_string(&json!({"type":"control_response", "response":{
                    "subtype":"success", "request_id":request_id, "response":response
                }}))?
                    + "\n"
            }
            PermissionReply::Codex {
                rpc_id,
                method,
                params,
            } => {
                let result = codex_approval_result(method, &decision, params);
                reply_frame(json!({"jsonrpc":"2.0", "id":rpc_id, "result":result}))
            }
        };
        tx.send(wire)
            .map_err(|_| anyhow!("Agent stdin closed before approval delivery"))?;
        state.permissions.remove(&key);
        let _ = self.out_tx.send(ServerEvent::PermissionResolved {
            session_id: session_id.into(),
            request_id: request_id.into(),
        });
        Ok(())
    }

    /// Surfaces a `codex app-server` request as the same card Claude's approvals arrive as.
    /// Returns whether the request became a pending approval.
    pub(super) fn publish_codex_permission(
        &self,
        session_id: &str,
        pid: u32,
        rpc_id: &serde_json::Value,
        method: &str,
        params: &serde_json::Value,
    ) -> bool {
        let Some(pending) =
            parse_codex_permission_request(session_id, rpc_id, method, params, now_ms())
        else {
            return false;
        };
        let prompt = pending.prompt.clone();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == pid && !p.interrupted)
            {
                return false;
            }
            state
                .permissions
                .insert((session_id.into(), prompt.request_id.clone()), pending);
        }
        let _ = self.out_tx.send(ServerEvent::PermissionRequest { prompt });
        true
    }

    pub(super) fn clear_permissions(&self, state: &mut ProcessState, session_id: &str) {
        state.permissions.retain(|(sid, request_id), _| {
            if sid != session_id {
                return true;
            }
            let _ = self.out_tx.send(ServerEvent::PermissionResolved {
                session_id: sid.clone(),
                request_id: request_id.clone(),
            });
            false
        });
    }

    pub fn replay_permissions(&self, session_id: &str) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for pending in state
            .permissions
            .values()
            .filter(|p| p.prompt.session_id == session_id)
        {
            let _ = self.out_tx.send(ServerEvent::PermissionRequest {
                prompt: pending.prompt.clone(),
            });
        }
    }

    pub fn send_sessions_with_permissions(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        mut sessions: Vec<SessionSummary>,
    ) {
        // Send discovery and replay under the same lock as responses, so a resolved
        // card cannot be resurrected by a slow disk discovery job.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for session in &mut sessions {
            session.waiting_for_permission =
                state.permissions.keys().any(|(sid, _)| sid == &session.id);
            session.needs_attention |= session.waiting_for_permission;
            self.apply_claude_permission_policy(&state, session);
            Self::apply_watchdog(&state, session);
        }
        let live_ids: HashSet<&str> = sessions
            .iter()
            .filter(|session| !session.archived)
            .map(|session| session.id.as_str())
            .collect();
        state
            .cached_telemetry
            .retain(|id, _| live_ids.contains(id.as_str()));
        for session in &sessions {
            if !session.archived {
                state.cached_telemetry.insert(
                    session.id.clone(),
                    (session.subworkers.clone(), session.board_pulse.clone()),
                );
            }
        }
        let listed: HashSet<_> = sessions.iter().map(|s| s.id.clone()).collect();
        let _ = reply.send(ServerEvent::Sessions { sessions });
        for pending in state
            .permissions
            .values()
            .filter(|p| listed.contains(&p.prompt.session_id))
        {
            let _ = self.out_tx.send(ServerEvent::PermissionRequest {
                prompt: pending.prompt.clone(),
            });
        }
    }

    /// Pushes one session whose subworkers or board pulse changed, refreshing the telemetry
    /// cache first so later transcript summaries never restore a stale badge.
    pub(crate) fn send_session_telemetry(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        mut session: SessionSummary,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        session.waiting_for_permission =
            state.permissions.keys().any(|(sid, _)| sid == &session.id);
        session.needs_attention |= session.waiting_for_permission;
        self.apply_claude_permission_policy(&state, &mut session);
        Self::apply_watchdog(&state, &mut session);
        if !session.archived {
            state.cached_telemetry.insert(
                session.id.clone(),
                (session.subworkers.clone(), session.board_pulse.clone()),
            );
        }
        let _ = reply.send(ServerEvent::SessionUpdated { session });
    }

    pub(super) async fn read_claude_output(
        &self,
        session_id: &str,
        pid: u32,
        stdout: tokio::process::ChildStdout,
        requested_bypass: bool,
    ) -> Option<String> {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        let mut last_error = None;
        while stream::read_bounded_line(&mut reader, &mut line).await {
            let raw = String::from_utf8_lossy(&line);
            let Ok(value) = serde_json::from_str::<serde_json::Value>(raw.trim()) else {
                if !raw.trim().is_empty() {
                    last_error = Some(preview(raw.trim(), 2048));
                }
                continue;
            };
            if let Some(error) = stream::output_error(&value) {
                last_error = Some(error);
            }
            self.record_claude_init(session_id, pid, requested_bypass, &value);
            if value["type"] == "rate_limit_event" {
                crate::usage_limits::record_claude_event(&self.home, &value);
            }
            self.room_output(session_id, pid, &value);
            if value["type"] == "result" {
                let failed = value["is_error"] == true
                    || value["subtype"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("error"));
                let detail = if failed {
                    value.to_string()
                } else {
                    String::new()
                };
                self.record_turn_outcome(session_id, pid, !failed, &detail);
            }
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == pid && !p.interrupted && p.stdin_tx.is_some())
            {
                continue;
            }
            if value["type"] == "result" {
                state
                    .active
                    .get_mut(session_id)
                    .and_then(ActiveSlot::running_mut)
                    .unwrap()
                    .stdin_tx
                    .take();
                self.clear_permissions(&mut state, session_id);
            } else if let Some(pending) =
                parse_claude_permission_request(session_id, &value, now_ms())
            {
                let prompt = pending.prompt.clone();
                state
                    .permissions
                    .insert((session_id.into(), prompt.request_id.clone()), pending);
                let _ = self.out_tx.send(ServerEvent::PermissionRequest { prompt });
            }
        }
        if let Some(error) = &last_error {
            self.record_turn_outcome(session_id, pid, false, error);
        }
        last_error
    }
}
