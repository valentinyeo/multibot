use super::*;
use multibot_proto::EscalationSignal;

pub(super) fn classify_auth_or_quota_failure(text: &str) -> Option<&'static str> {
    let text = text.to_ascii_lowercase();
    if [
        "oauth",
        "auth expired",
        "authentication expired",
        "invalid token",
        "token expired",
        "authentication_error",
        "invalid_grant",
        "please login",
        "please log in",
        "re-authenticate",
        "reauthenticate",
        "unauthorized",
    ]
    .iter()
    .any(|needle| text.contains(needle))
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "401")
    {
        return Some("login expired or invalid");
    }
    if ["credit balance is too low", "billing"]
        .iter()
        .any(|needle| text.contains(needle))
    {
        return Some("billing or credits unavailable");
    }
    if [
        "weekly quota",
        "usage limit",
        "rate limit",
        "rate_limit",
        "rate-limit",
        "hit your limit",
        "quota exceeded",
        "quota_exceeded",
        "insufficient_quota",
        "resource_exhausted",
    ]
    .iter()
    .any(|needle| text.contains(needle))
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "429")
    {
        return Some("usage or rate limit reached");
    }
    None
}

#[derive(Default)]
pub(super) struct AuthQuotaWatchdog {
    pub consecutive_auth_quota_failures: u32,
    pub blocked_reason: Option<String>,
    // A result and its process exit describe the same turn, not two failures.
    pub completed_turn: Option<ActiveTurn>,
    pub agent: Option<AgentKind>,
}

impl AuthQuotaWatchdog {
    fn record(&mut self, successful: bool, text: &str) {
        if successful {
            self.reset();
        } else if let Some(category) = classify_auth_or_quota_failure(text) {
            self.consecutive_auth_quota_failures =
                self.consecutive_auth_quota_failures.saturating_add(1);
            if self.consecutive_auth_quota_failures >= 2 && self.blocked_reason.is_none() {
                self.blocked_reason =
                    Some(format!("Paused after 2 auth/quota failures: {category}"));
            }
        } else {
            self.consecutive_auth_quota_failures = 0;
        }
    }

    fn reset(&mut self) {
        self.consecutive_auth_quota_failures = 0;
        self.blocked_reason = None;
    }
}

impl ProcessManager {
    pub(super) fn record_turn_outcome(
        &self,
        session_id: &str,
        pid: u32,
        successful: bool,
        text: &str,
    ) {
        let changed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == pid && !p.interrupted)
            {
                return;
            }
            let watchdog = state.watchdogs.entry(session_id.into()).or_default();
            let turn = ActiveTurn::Running(pid);
            if watchdog.completed_turn == Some(turn) {
                return;
            }
            let before = watchdog.blocked_reason.clone();
            watchdog.record(successful, text);
            watchdog.completed_turn = Some(turn);
            before != watchdog.blocked_reason
        };
        if changed {
            self.publish_session_summary(session_id);
        }
    }

    pub(super) fn resume_after_human_prompt(&self, session_id: &str) {
        let changed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(watchdog) = state.watchdogs.get_mut(session_id) else {
                return;
            };
            let changed = watchdog.blocked_reason.is_some();
            watchdog.reset();
            changed
        };
        if changed {
            self.publish_session_summary(session_id);
        }
    }

    pub(super) fn apply_watchdog(state: &ProcessState, session: &mut SessionSummary) {
        session.blocked_reason = state
            .watchdogs
            .get(&session.id)
            .and_then(|w| w.blocked_reason.clone());
        if let Some(reason) = &session.blocked_reason {
            session.needs_attention = true;
            session.escalation = Some(EscalationSignal::Notify);
            session.last_assistant_preview = Some(reason.clone());
        }
    }

    pub(crate) fn send_session_updated(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        mut session: SessionSummary,
    ) {
        // The schedule file is the truth, so a stale summary can never revive a mode turned off.
        session.proactive = crate::proactive::load(&self.home, &session.id);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.apply_claude_permission_policy(&state, &mut session);
        Self::apply_watchdog(&state, &mut session);
        if !session.archived
            && let Some((subworkers, board_pulse)) = state.cached_telemetry.get(&session.id)
        {
            if session.subworkers.is_empty() && !subworkers.is_empty() {
                session.subworkers = subworkers.clone();
            }
            if session.board_pulse.is_none() && board_pulse.is_some() {
                session.board_pulse = board_pulse.clone();
            }
        }
        let _ = reply.send(ServerEvent::SessionUpdated { session });
    }

    pub(crate) fn publish_session_summary(&self, session_id: &str) {
        let metadata = MetadataStore::load(&self.home);
        let meta = metadata.get(session_id);
        let agent = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watchdogs
            .get(session_id)
            .and_then(|w| w.agent)
            .or_else(|| meta.and_then(|m| m.agent))
            .unwrap_or(AgentKind::Claude);
        let path = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .map(|p| p.source_path.clone())
        }
        .unwrap_or_else(|| {
            self.resolve_session_source_path(session_id, agent, meta.and_then(|m| m.cwd.as_deref()))
        });
        let archive = ArchiveStore::load(&self.home);
        let live = LiveActivity::cached(&self.home);
        let active = self.active_session_ids();
        let connected = self.connected_session_ids();
        let pids = self.active_session_pids();
        let index = crate::server_workspaces::ServerWorkspaceIndex::load_default_cached();
        let ctx = DiscoveryContext {
            active_session_ids: &active,
            active_session_pids: &pids,
            connected_session_ids: &connected,
            metadata: &metadata,
            archive: &archive,
            live: &live,
            include_archived: true,
            server_workspaces: &index,
        };
        let mut summary = if path.is_file() {
            summarize_session_by_agent(agent, &path, now_ms(), &ctx)
        } else {
            SessionSummary {
                id: session_id.into(),
                agent,
                title: meta.and_then(|m| m.title.clone()).unwrap_or_default(),
                cwd: meta.and_then(|m| m.cwd.clone()),
                source_path: path.to_string_lossy().into_owned(),
                working: active.contains(session_id),
                ..Default::default()
            }
        };
        summary.id = session_id.into();
        self.send_session_updated(&self.out_tx, summary);
    }
}
