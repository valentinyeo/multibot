//! Moves a chat from an older model release to the newest one of the same family.

use super::*;
use multibot_proto::{ModelChoice, is_newer_model, upgrade_model_choice};

/// `options` on the newest release `catalog` offers, or `None` when they already name it.
#[cold]
#[inline(never)]
fn upgraded_options(
    agent: AgentKind,
    options: &SessionOptions,
    catalog: &[ModelChoice],
) -> Option<SessionOptions> {
    let raw = match options.model.as_deref() {
        Some(model) => model,
        None if agent == AgentKind::Antigravity && options.effort.is_some() => {
            DEFAULT_ANTIGRAVITY_MODEL
        }
        None => return None,
    };
    let (base, own_effort) = if agent == AgentKind::Antigravity {
        strip_antigravity_effort_suffix(raw)
    } else {
        (raw.trim(), None)
    };
    let newest = upgrade_model_choice(agent, base, catalog);
    (!newest.eq_ignore_ascii_case(base)).then(|| SessionOptions {
        model: Some(newest.to_string()),
        effort: options.effort.or(own_effort),
        permission: options.permission,
    })
}

/// How a prompt's options compare to the ones a live Antigravity host was launched with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LiveOptions {
    Same,
    /// The user asked for something else.
    Changed,
    /// Only an idle host is replaced: a newer release of the running model is out, or the
    /// Antigravity login changed.
    UpgradeDue,
}

/// The client's options, with whatever they leave out taken from what this chat last saved.
#[cold]
#[inline(never)]
fn chosen_options(
    agent: AgentKind,
    options: &SessionOptions,
    stored: Option<&SessionMetaEntry>,
) -> SessionOptions {
    let model = options.model.clone().or_else(|| {
        stored
            .and_then(|entry| entry.model.clone())
            .filter(|model| !model.trim().is_empty())
    });
    // An effort alone would make Antigravity pick a model nobody chose.
    let keep_effort = agent != AgentKind::Antigravity || model.is_some();
    SessionOptions {
        effort: options.effort.or_else(|| {
            stored
                .and_then(|entry| entry.effort)
                .filter(|_| keep_effort)
        }),
        model,
        permission: options.permission,
    }
}

impl ProcessManager {
    /// The options a turn launches with. A model or effort picked earlier has to survive an app
    /// restart and a turn sent from another device, and an older model moves to its newest
    /// release. Saves the result, so the next turn and the session list see the same model.
    #[cold]
    #[inline(never)]
    pub(super) fn launch_options(
        &self,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        is_new_session: bool,
        options: Option<&SessionOptions>,
    ) -> SessionOptions {
        let metadata = MetadataStore::load(&self.home);
        let stored = metadata.get(session_id);
        let stored_model = stored.and_then(|entry| entry.model.as_deref());
        let stored_effort = stored.and_then(|entry| entry.effort);
        let chosen = chosen_options(agent, options.unwrap_or(&SessionOptions::default()), stored);
        let catalog = crate::continuity::upgrade_catalog(&self.home, agent);
        let upgraded = (chosen.model.is_none() && !is_new_session)
            .then(|| self.recorded_upgrade(session_id, agent, cwd, &chosen, &catalog))
            .flatten()
            .or_else(|| upgraded_options(agent, &chosen, &catalog));
        // A client can put an Antigravity chat back on its own defaults, so a plain pick is only
        // saved over an earlier saved one.
        let save = agent != AgentKind::Antigravity || upgraded.is_some() || stored_model.is_some();
        let effective = upgraded.unwrap_or(chosen);
        let model = effective
            .model
            .clone()
            .filter(|model| save && stored_model != Some(model.as_str()));
        let effort = effective
            .effort
            .filter(|effort| save && stored_effort != Some(*effort));
        if model.is_some() || effort.is_some() {
            let _ = MetadataStore::update(&self.home, |meta| {
                let entry = meta.sessions.entry(session_id.to_string()).or_default();
                if model.is_some() {
                    entry.model = model;
                }
                if effort.is_some() {
                    entry.effort = effort;
                }
            });
        }
        effective
    }

    /// The upgrade for a chat that never saved a model, judged by the one its transcript last ran
    /// on. A transcript already on the newest release keeps launching without a model override.
    #[cold]
    #[inline(never)]
    fn recorded_upgrade(
        &self,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        options: &SessionOptions,
        catalog: &[ModelChoice],
    ) -> Option<SessionOptions> {
        if catalog.is_empty() {
            return None;
        }
        let path = match agent {
            AgentKind::Antigravity => {
                let conversation = self.resolve_agy_conversation(session_id, false);
                self.agy_history_sink(session_id, conversation.as_deref())
            }
            _ => self.resolve_session_source_path(session_id, agent, cwd),
        };
        let model = crate::providers::last_recorded_model(agent, &path)?;
        let upgraded = upgraded_options(
            agent,
            &SessionOptions {
                model: Some(model.clone()),
                ..options.clone()
            },
            catalog,
        )?;
        is_newer_model(agent, upgraded.model.as_deref()?, &model).then_some(upgraded)
    }

    /// Whether a live Antigravity host can take a prompt sent with `options`.
    ///
    /// Runs under the state lock, so it must only read files. Both sides are compared on their
    /// newest release: a client that keeps sending the old id did not change anything. `idle` is
    /// false while a turn or its background work runs, which an upgrade must never cut off.
    #[cold]
    #[inline(never)]
    pub(super) fn live_antigravity_options(
        &self,
        session_id: &str,
        running: &SessionOptions,
        options: Option<&SessionOptions>,
        idle: bool,
    ) -> LiveOptions {
        let agent = AgentKind::Antigravity;
        let catalog = crate::continuity::upgrade_catalog(&self.home, agent);
        let newest = |options: &SessionOptions| {
            upgraded_options(agent, options, &catalog).unwrap_or_else(|| options.clone())
        };
        let current = newest(running);
        if let Some(options) = options {
            let metadata = MetadataStore::load(&self.home);
            let requested = chosen_options(agent, options, metadata.get(session_id));
            if newest(&requested) != current {
                return LiveOptions::Changed;
            }
        }
        let upgrade_due = idle
            && (current != *running
                || (running.model.is_none()
                    && self
                        .recorded_upgrade(session_id, agent, None, running, &catalog)
                        .is_some()));
        if upgrade_due {
            LiveOptions::UpgradeDue
        } else {
            LiveOptions::Same
        }
    }
}
