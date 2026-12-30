use crate::app::MultibotView;
use crate::state::SharedAppStore;
use gpui_kit::{Context, Window};
use multibot_core::cache::{CacheKey, CachedSession};
use multibot_core::outbox::ChatOutbox;
use multibot_core::workspaces::{PaletteCategory, PaletteRow, canonical_session_key};
use multibot_proto::{
    AgentKind, CliVersionInfo, ClientRequest, HandoverContext, HarnessChoice, ModelChoice,
    SessionSummary, is_newer_semver,
};
use std::collections::{BTreeMap, HashMap};

/// The harness CLI versions each host's daemon last reported.
pub(crate) type HostCliVersions = HashMap<String, BTreeMap<AgentKind, CliVersionInfo>>;

/// One harness CLI on one host, and the newer version known to exist, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedCliVersion {
    pub installed: String,
    pub update_available: Option<String>,
}

impl ResolvedCliVersion {
    pub(crate) fn label(&self) -> String {
        match &self.update_available {
            Some(latest) => format!("v{} · {latest} available", self.installed),
            None => format!("v{}", self.installed),
        }
    }
}

/// Compares the host's CLI with the newest version any host has installed or seen published, so
/// an outdated harness shows up even when it has no public registry to ask.
pub(crate) fn resolve_cli_version_for_host(
    host: &str,
    agent: AgentKind,
    all_hosts: &HostCliVersions,
) -> Option<ResolvedCliVersion> {
    let installed = all_hosts.get(host)?.get(&agent)?.installed.as_str();
    let newest = all_hosts
        .values()
        .filter_map(|versions| versions.get(&agent))
        .flat_map(|info| std::iter::once(info.installed.as_str()).chain(info.latest.as_deref()))
        .fold(installed, |newest, candidate| {
            if is_newer_semver(newest, candidate) {
                candidate
            } else {
                newest
            }
        });
    Some(ResolvedCliVersion {
        installed: installed.to_string(),
        update_available: (newest != installed).then(|| newest.to_string()),
    })
}

impl MultibotView {
    /// Records one host's harness catalog. A daemon that reports no CLI versions (an older build,
    /// or one still probing) keeps the versions already known for that host.
    pub(crate) fn store_host_harnesses(
        &mut self,
        host: &str,
        choices: Vec<HarnessChoice>,
        models: Vec<ModelChoice>,
        cli_versions: BTreeMap<AgentKind, CliVersionInfo>,
    ) {
        self.chat_state.harness_choices.insert(host.into(), choices);
        self.chat_state.harness_models.insert(host.into(), models);
        if !cli_versions.is_empty() {
            self.connection
                .host_cli_versions
                .insert(host.into(), cli_versions);
        }
    }

    /// The CLI version of `agent` on the host the composer currently talks to.
    pub(crate) fn active_cli_version(&self, agent: AgentKind) -> Option<ResolvedCliVersion> {
        resolve_cli_version_for_host(
            self.active_session_host(),
            agent,
            &self.connection.host_cli_versions,
        )
    }

    pub(crate) fn provider_choices(&self) -> Vec<HarnessChoice> {
        self.chat_state
            .harness_choices
            .get(self.active_session_host())
            .cloned()
            .unwrap_or_else(HarnessChoice::defaults)
    }

    /// Live models the host reported for one harness, in the daemon's order.
    pub(crate) fn provider_models(&self, agent: AgentKind) -> Vec<ModelChoice> {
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
        let choices = self.provider_choices();
        let session_agent = self.selection.selected_session.as_ref().map(|s| s.agent);
        let model = self.active_composer_options().model;
        // A model without a row of its own belongs to its harness's plain row.
        let model_has_row = choices
            .iter()
            .any(|choice| Some(choice.agent) == session_agent && choice.model == model);
        choices
            .into_iter()
            .enumerate()
            .filter(|(_, choice)| choice.label.to_lowercase().contains(&query))
            .map(|(index, choice)| {
                let active = Some(choice.agent) == session_agent
                    && (choice.model == model || (choice.model.is_none() && !model_has_row));
                PaletteRow::Command {
                    id: format!("pal-provider-{index}"),
                    chord: self
                        .active_cli_version(choice.agent)
                        .map(|version| version.label())
                        .into_iter()
                        .chain(active.then(|| "Active".to_string()))
                        .collect::<Vec<_>>()
                        .join(" · "),
                    label: choice.label,
                    category: PaletteCategory::Sessions,
                    destructive: false,
                    match_rank: 0,
                    frecency: 0,
                }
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
        self.terminal.move_scope(&old, &new);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn host(installed: &str, latest: Option<&str>) -> BTreeMap<AgentKind, CliVersionInfo> {
        let info = CliVersionInfo {
            installed: installed.into(),
            latest: latest.map(Into::into),
        };
        [(AgentKind::Codex, info)].into()
    }

    #[test]
    fn cli_version_resolves_against_the_registry_and_every_peer_host() {
        for (local, peer, expected) in [
            (host("0.180.0", Some("0.180.0")), None, "v0.180.0"),
            (
                host("0.160.0", Some("0.180.0")),
                None,
                "v0.160.0 · 0.180.0 available",
            ),
            (
                host("0.160.0", None),
                Some(host("0.170.0", None)),
                "v0.160.0 · 0.170.0 available",
            ),
            (
                host("0.160.0", Some("0.170.0")),
                Some(host("0.150.0", Some("0.180.0"))),
                "v0.160.0 · 0.180.0 available",
            ),
            (
                host("0.180.0", None),
                Some(host("0.160.0", Some("0.170.0"))),
                "v0.180.0",
            ),
        ] {
            let mut all_hosts = HostCliVersions::from([("local".to_string(), local)]);
            all_hosts.extend(peer.map(|versions| ("peer".to_string(), versions)));
            let resolved =
                resolve_cli_version_for_host("local", AgentKind::Codex, &all_hosts).unwrap();
            assert_eq!(resolved.label(), expected);
            assert_eq!(
                resolve_cli_version_for_host("local", AgentKind::Claude, &all_hosts),
                None
            );
            assert_eq!(
                resolve_cli_version_for_host("unknown", AgentKind::Codex, &all_hosts),
                None
            );
        }
    }
}
