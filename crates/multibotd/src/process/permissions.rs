use super::*;

pub(super) struct PendingPermission {
    pub prompt: PermissionPrompt,
    raw_input: serde_json::Value,
    permission_suggestions: Vec<serde_json::Value>,
}

fn preview(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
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
        raw_input,
        permission_suggestions: suggestions,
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
            .ok_or_else(|| anyhow!("Claude is no longer accepting approval responses"))?;
        let response = match decision {
            PermissionDecision::AllowOnce => {
                json!({"behavior":"allow", "updatedInput":pending.raw_input})
            }
            PermissionDecision::AllowForSession => {
                if pending.permission_suggestions.is_empty() {
                    return Err(anyhow!(
                        "Claude did not offer session approval for this action"
                    ));
                }
                json!({"behavior":"allow", "updatedInput":pending.raw_input, "updatedPermissions":pending.permission_suggestions})
            }
            PermissionDecision::Deny { message } => {
                json!({"behavior":"deny", "message":message.unwrap_or_else(|| "Denied by user in Multibot".into())})
            }
        };
        let wire = serde_json::to_string(&json!({"type":"control_response", "response":{
            "subtype":"success", "request_id":request_id, "response":response
        }}))?
            + "\n";
        tx.send(wire)
            .map_err(|_| anyhow!("Claude stdin closed before approval delivery"))?;
        state.permissions.remove(&key);
        let _ = self.out_tx.send(ServerEvent::PermissionResolved {
            session_id: session_id.into(),
            request_id: request_id.into(),
        });
        Ok(())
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
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for session in &mut sessions {
            session.waiting_for_permission =
                state.permissions.keys().any(|(sid, _)| sid == &session.id);
            session.needs_attention |= session.waiting_for_permission;
            self.apply_claude_permission_policy(&state, session);
            Self::apply_watchdog(&state, session);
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

    pub(super) async fn read_claude_output(
        self: &Arc<Self>,
        session_id: &str,
        pid: u32,
        stdout: tokio::process::ChildStdout,
        requested_bypass: bool,
    ) -> Option<String> {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        let mut last_error = None;
        let mut delivered = false;
        while stream::read_bounded_line(&mut reader, &mut line).await {
            let raw = String::from_utf8_lossy(&line);
            let Ok(value) = serde_json::from_str::<serde_json::Value>(raw.trim()) else {
                if !raw.trim().is_empty() {
                    last_error = Some(preview(raw.trim(), 2048));
                }
                continue;
            };
            // `system` events (init, hooks) can come before Claude records the prompt.
            if !delivered && value["type"] != "system" {
                delivered = true;
                self.prompt_delivered(session_id, pid);
            }
            if let Some(error) = stream::output_error(&value) {
                last_error = Some(error);
            }
            self.record_claude_init(session_id, pid, requested_bypass, &value);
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
