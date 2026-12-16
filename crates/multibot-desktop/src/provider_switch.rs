use crate::app::MultibotView;
use crate::state::SharedAppStore;
use gpui_kit::{Context, Window};
use multibot_core::cache::{CacheKey, CachedSession};
use multibot_core::outbox::ChatOutbox;
use multibot_core::workspaces::{PaletteCategory, PaletteRow, canonical_session_key};
use multibot_proto::{AgentKind, ClientRequest, HandoverContext, HarnessChoice, SessionSummary};

impl MultibotView {
    pub(crate) fn provider_choices(&self) -> Vec<HarnessChoice> {
        self.chat_state
            .harness_choices
            .get(self.active_session_host())
            .cloned()
            .unwrap_or_else(HarnessChoice::defaults)
    }

    /// Live models the host reported for one harness, in the daemon's order.
    pub(crate) fn provider_models(&self, agent: AgentKind) -> Vec<multibot_proto::ModelChoice> {
        self.chat_state
            .harness_models
            .get(self.active_session_host())
            .map(|models| {
                models
                    .iter()
                    .filter(|model| model.agent == agent)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn open_provider_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .selection
            .selected_session
            .as_ref()
            .is_none_or(|s| s.agent == AgentKind::Shell)
        {
            self.notice = Some("Open a chat before switching provider / harness.".into());
            cx.notify();
            return;
        }
        self.chat_state.composer_menu_open = false;
        self.open_palette(window, cx);
        self.palette_state.mode = crate::palette::PaletteMode::ProviderPicker;
        if let Some(tx) = self.active_session_tx() {
            let _ = tx.send(ClientRequest::ListHarnesses);
        }
        cx.notify();
    }

    pub(crate) fn provider_picker_rows(&self, query: &str) -> Vec<PaletteRow> {
        let query = query.to_lowercase();
        self.provider_choices()
            .into_iter()
            .enumerate()
            .filter(|(_, choice)| choice.label.to_lowercase().contains(&query))
            .map(|(index, choice)| PaletteRow::Command {
                id: format!("pal-provider-{index}"),
                label: choice.label,
                chord: String::new(),
                category: PaletteCategory::Sessions,
                destructive: false,
                match_rank: 0,
                frecency: 0,
            })
            .collect()
    }

    pub(crate) fn request_harness_switch(&mut self, target: HarnessChoice, cx: &mut Context<Self>) {
        let Some(session) = self.selection.selected_session.clone() else {
            return;
        };
        // Picking the provider and model already in use is a no-op in the picker.
        if target.agent == session.agent && target.model == self.active_composer_options().model {
            return;
        }
        self.dispatch_harness_transition(
            target,
            "Switching provider / harness…",
            "Wait for the current turn before switching.",
            "Reconnect before switching provider / harness.",
            cx,
        );
    }

    /// Restarts the open session on the same harness and model: the daemon rotates the
    /// provider thread in place, keeps the permanent chat id and carries the conversation over.
    pub(crate) fn restart_active_session(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.selection.selected_session.clone() else {
            self.notice = Some("Open an agent chat before restarting the session.".into());
            cx.notify();
            return;
        };
        if session.agent == AgentKind::Shell {
            self.notice = Some("Open an agent chat before restarting the session.".into());
            cx.notify();
            return;
        }
        // Transcript model labels are for display, not CLI overrides.
        let model = self.active_composer_options().model.clone();
        let target = HarnessChoice {
            agent: session.agent,
            model,
            label: session.agent.label().into(),
        };
        self.dispatch_harness_transition(
            target,
            "Restarting session…",
            "Wait for the current turn before restarting.",
            "Reconnect before restarting the session.",
            cx,
        );
    }

    /// The single place a harness transition is sent, shared by the provider picker
    /// and the session restart so both carry the same handover and busy guard.
    fn dispatch_harness_transition(
        &mut self,
        target: HarnessChoice,
        pending_notice: &str,
        busy_notice: &str,
        offline_notice: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(mut session) = self.selection.selected_session.clone() else {
            return;
        };
        let host = self.active_session_host();
        let key = self.session_key_for(&session);
        let outbox_key = ChatOutbox::session_key(host, session.agent, &session.id);
        let dispatching = self
            .outbox
            .shared_chat_outbox
            .lock()
            .map(|shared| shared.outbox.dispatching.contains_key(&outbox_key))
            .unwrap_or(true);
        if self.is_session_turn_busy(&key, &session, host)
            || dispatching
            || self.chat_state.pending_harness_switch.is_some()
        {
            self.notice = Some(busy_notice.into());
            cx.notify();
            return;
        }
        session.title = self
            .sidebar_state
            .workspace_store
            .effective_title(&key, &session.title)
            .to_string();
        session.workspace = self
            .sidebar_state
            .workspace_store
            .workspace_by_id(
                &self
                    .sidebar_state
                    .workspace_store
                    .effective_workspace_id(&key),
            )
            .map(|w| w.name.clone());
        let request = ClientRequest::SwitchHarness {
            session: session.clone(),
            target,
            context: HandoverContext::from_messages(&self.history.messages),
        };
        if self
            .active_session_tx()
            .is_some_and(|tx| tx.send(request).is_ok())
        {
            self.chat_state.pending_harness_switch = Some(session.id);
            self.notice = Some(pending_notice.into());
        } else {
            self.notice = Some(offline_notice.into());
        }
        cx.notify();
    }

    pub(crate) fn apply_harness_switch(
        &mut self,
        host: &str,
        previous: SessionSummary,
        session: SessionSummary,
        cx: &mut Context<Self>,
    ) {
        let old = canonical_session_key(host, previous.agent, &previous.id);
        let new = canonical_session_key(host, session.agent, &session.id);
        let mut previous_options = self
            .chat_state
            .composer_options
            .remove(&old)
            .unwrap_or_default();
        previous_options.effort = previous_options.effort.or(previous.effort);
        // Older daemons may echo display labels instead of CLI model overrides.
        previous_options.model = session
            .model
            .clone()
            .filter(|model| !model.chars().any(char::is_whitespace));
        let (carried, dropped) = session.agent.carry_options_to(&previous_options);
        self.chat_state
            .composer_options
            .insert(new.clone(), carried);
        self.sidebar_state
            .workspace_store
            .replace_session_key(&old, &new);
        if cx.has_global::<SharedAppStore>() {
            cx.global_mut::<SharedAppStore>()
                .apply_harness_switch(host, &previous, &session);
            self.sync_from_shared_store(cx);
        } else {
            self.connection
                .sessions
                .retain(|s| s.id != previous.id || s.agent != previous.agent);
            self.connection.sessions.insert(0, session.clone());
        }
        if self.chat_state.pending_harness_switch.as_deref() == Some(&previous.id) {
            self.chat_state.pending_harness_switch = None;
        }
        if self.active_session_host() == host
            && self
                .selection
                .selected_session
                .as_ref()
                .is_some_and(|s| s.id == previous.id && s.agent == previous.agent)
        {
            let old_cache = CacheKey::new(host, previous.agent, &previous.id);
            let mut cached = self
                .history
                .chat_cache
                .get(&old_cache)
                .cloned()
                .unwrap_or_else(|| CachedSession {
                    messages: self.history.messages.clone(),
                    ..Default::default()
                });
            cached.source_path = session.source_path.clone();
            cached.probe_sha256 = None;
            self.history
                .chat_cache
                .put(CacheKey::new(host, session.agent, &session.id), cached);
            if let Some(tx) = self.active_session_tx() {
                let _ = tx.send(ClientRequest::UnwatchSession {
                    session_id: Some(previous.id.clone()),
                });
            }
            self.open_session_on_host(host.into(), session.clone(), false, cx);
            if let Some(draft) = self.chat_state.session_drafts.remove(&old) {
                self.chat_state.pending_draft_content = Some(draft.content);
                self.chat_state.reply_quote = draft.reply_quote;
                self.chat_state.quoted_snippets = draft.quoted_snippets;
                self.chat_state.pending_attachments = draft.pending_attachments;
            }
            let mut notice = if previous.agent == session.agent
                && (previous.model == session.model || session.model.is_none())
            {
                format!(
                    "Restarted {} session. Conversation preserved.",
                    session.agent.label()
                )
            } else {
                format!(
                    "Switched to {}. Conversation preserved.",
                    session.agent.label()
                )
            };
            for option in dropped {
                notice.push_str(&format!(
                    " {option} reset (not supported by {}).",
                    session.agent.label()
                ));
            }
            self.notice = Some(notice);
        }
        if let Some(draft) = self.chat_state.session_drafts.remove(&old) {
            self.chat_state.session_drafts.insert(new, draft);
        }
        self.persist_workspace_store_if_enabled();
        cx.notify();
    }
}
