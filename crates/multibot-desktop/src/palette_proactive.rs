//! The `Ctrl+K` picker that turns proactive mode on, retunes it, runs it now, or turns it off.
use super::*;
use multibot_proto::{PROACTIVE_DEFAULT_INTERVAL_MINS, ProactiveConfig};

const RUN_NOW_ID: &str = "pal-proactive-run-now";
const OFF_ID: &str = "pal-proactive-off";

struct Preset {
    id: &'static str,
    label: &'static str,
    interval_mins: u32,
    description: &'static str,
    /// Words that show this row instead of being read as a watch goal.
    filters: &'static [&'static str],
}

static PROACTIVE_PRESETS: [Preset; 4] = [
    Preset {
        id: "pal-proactive-60",
        label: "Every 1 hour",
        interval_mins: PROACTIVE_DEFAULT_INTERVAL_MINS,
        description: "Balanced check-ins (Recommended)",
        filters: &["60", "1h", "hour"],
    },
    Preset {
        id: "pal-proactive-30",
        label: "Every 30 minutes",
        interval_mins: 30,
        description: "Active watch (Grok Bot / Dots)",
        filters: &["30"],
    },
    Preset {
        id: "pal-proactive-240",
        label: "Every 4 hours",
        interval_mins: 240,
        description: "Periodic brief (Duet)",
        filters: &["240", "4h", "hour"],
    },
    Preset {
        id: "pal-proactive-1440",
        label: "Every 24 hours",
        interval_mins: 1440,
        description: "Daily morning brief",
        filters: &["24", "daily", "hour"],
    },
];

const RUN_NOW_FILTERS: &[&str] = &["now", "check"];
const OFF_FILTERS: &[&str] = &["off", "disable", "stop"];

/// What the text in the picker means. Rows and the pick both read it, so they cannot disagree.
#[derive(Debug, PartialEq, Eq)]
enum PickerQuery {
    /// Empty, or still the goal the picker was opened with.
    Unedited {
        goal: String,
    },
    /// Exactly one of the filter words. The saved goal stays.
    Filter {
        word: String,
        goal: String,
    },
    Goal(String),
}

impl PickerQuery {
    fn parse(query: &str, current_goal: &str) -> Self {
        let trimmed = query.trim();
        let word = trimmed.to_lowercase();
        if trimmed.is_empty() || trimmed == current_goal {
            Self::Unedited {
                goal: trimmed.into(),
            }
        } else if PROACTIVE_PRESETS
            .iter()
            .map(|preset| preset.filters)
            .chain([RUN_NOW_FILTERS, OFF_FILTERS])
            .any(|filters| filters.contains(&word.as_str()))
        {
            Self::Filter {
                word,
                goal: current_goal.into(),
            }
        } else {
            Self::Goal(trimmed.into())
        }
    }

    fn shows(&self, filters: &[&str]) -> bool {
        match self {
            Self::Filter { word, .. } => filters.contains(&word.as_str()),
            Self::Unedited { .. } | Self::Goal(_) => true,
        }
    }

    fn goal(&self) -> &str {
        match self {
            Self::Unedited { goal } | Self::Filter { goal, .. } | Self::Goal(goal) => goal,
        }
    }
}

fn row(id: &str, label: String, chord: &str) -> PaletteRow {
    PaletteRow::Command {
        id: id.into(),
        label,
        chord: chord.into(),
        category: PaletteCategory::Sessions,
        destructive: false,
        match_rank: 0,
        frecency: 0,
    }
}

impl MultibotView {
    /// The session's schedule while proactive mode is on.
    pub(super) fn proactive_config(&self, session_key: &str) -> Option<ProactiveConfig> {
        self.find_session_by_key(session_key)?
            .proactive
            .filter(|config| config.enabled)
    }

    pub(super) fn proactive_picker_rows(&self, session_key: &str, query: &str) -> Vec<PaletteRow> {
        let current = self.proactive_config(session_key);
        let query = PickerQuery::parse(query, current.as_ref().map_or("", |c| c.goal.as_str()));
        let mut rows: Vec<PaletteRow> = PROACTIVE_PRESETS
            .iter()
            .filter(|preset| query.shows(preset.filters))
            .map(|preset| {
                let label = match query.goal() {
                    "" => format!("{} — {}", preset.label, preset.description),
                    goal => format!("{} — Goal: {goal}", preset.label),
                };
                let active = current
                    .as_ref()
                    .is_some_and(|config| config.interval_mins == preset.interval_mins);
                row(preset.id, label, if active { "Active" } else { "" })
            })
            .collect();
        if current.is_some() && !matches!(query, PickerQuery::Goal(_)) {
            for (id, label, filters) in [
                (
                    RUN_NOW_ID,
                    "Check in now — Run a proactive pass right away",
                    RUN_NOW_FILTERS,
                ),
                (
                    OFF_ID,
                    "Turn off proactive mode — Return to manual chat",
                    OFF_FILTERS,
                ),
            ] {
                if query.shows(filters) {
                    rows.push(row(id, label.into(), ""));
                }
            }
        }
        rows
    }

    /// Opens the picker for the tab-context chat, or the selected one.
    pub(super) fn open_proactive_picker(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        // Read before `open_palette`, which resets the mode that names the tab-context chat.
        let session_key = self
            .palette_state
            .mode
            .target_session_key()
            .map(str::to_string)
            .or_else(|| {
                self.selection
                    .selected_session
                    .as_ref()
                    .map(|session| self.session_key_for(session))
            });
        let target = session_key
            .and_then(|key| self.find_session_by_key(&key).map(|session| (key, session)));
        let refusal = match &target {
            None => Some("Select a session first."),
            Some((_, session)) if session.agent == AgentKind::Shell => {
                Some("Shell sessions cannot use proactive mode.")
            }
            Some(_) => None,
        };
        if let Some(refusal) = refusal {
            self.notice = Some(refusal.into());
            self.close_palette();
            cx.notify();
            return;
        }
        let Some((session_key, _)) = target else {
            return;
        };
        let goal = self
            .proactive_config(&session_key)
            .map(|config| config.goal)
            .unwrap_or_default();
        if let Some(window) = window {
            self.open_palette(window, cx);
            self.inputs.palette_input.update(cx, |input, cx| {
                input.set_placeholder(
                    "Optional watch goal, or press Enter for 1h check-ins...",
                    window,
                    cx,
                );
                input.set_value(goal, window, cx);
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        self.palette_state.mode = PaletteMode::ProactivePicker { session_key };
        self.palette_state.selected_index = 0;
        self.active_modal = ActiveModal::Palette;
        cx.notify();
    }

    pub(super) fn apply_proactive_choice(&mut self, session_key: &str, id: &str, query: &str) {
        let Some((host, session)) = self.host_for_session_key(session_key) else {
            self.notice = Some("That session is no longer available.".into());
            return;
        };
        // The daemon skips a check-in it cannot start now, so never claim that it started.
        let busy = session.working || session.blocked_reason.is_some();
        let current = session.proactive.filter(|config| config.enabled);
        let (proactive, notice) = if id == OFF_ID {
            (None, "Proactive mode off.".to_string())
        } else if id == RUN_NOW_ID {
            let Some(config) = current else {
                return;
            };
            let notice = if busy {
                "Chat is busy or paused. The next check-in runs on schedule."
            } else {
                "Proactive check-in started."
            };
            (Some(config), notice.to_string())
        } else {
            let Some(preset) = PROACTIVE_PRESETS.iter().find(|preset| preset.id == id) else {
                return;
            };
            let saved_goal = current.as_ref().map_or("", |c| c.goal.as_str());
            let config = ProactiveConfig {
                enabled: true,
                interval_mins: preset.interval_mins,
                goal: PickerQuery::parse(query, saved_goal).goal().into(),
                last_run_ms: current.as_ref().and_then(|c| c.last_run_ms),
                next_run_ms: None,
            }
            .sanitized();
            let cadence = match config.cadence_label() {
                label if label == "Daily" => "daily".to_string(),
                label => format!("every {label}"),
            };
            let first = if busy {
                "Chat is busy or paused, so the first check-in runs on schedule."
            } else {
                "Starting first check-in."
            };
            (
                Some(config),
                format!("Proactive mode on ({cadence}). {first}"),
            )
        };
        let request = ClientRequest::SetSessionProactive {
            session_id: session.id,
            agent: session.agent,
            source_path: Some(session.source_path).filter(|path| !path.is_empty()),
            run_now: proactive.is_some(),
            proactive,
        };
        let sent = self
            .tx_for_host(&host)
            .is_some_and(|tx| tx.send(request).is_ok());
        self.notice = Some(if sent {
            notice
        } else {
            format!("{host} is not connected. Proactive mode was not changed.")
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_filter_word_filters_and_the_goal_survives_it() {
        let parse = |query: &str| PickerQuery::parse(query, "Watch CI");
        for query in ["", "  ", "Watch CI", " Watch CI "] {
            assert!(
                matches!(parse(query), PickerQuery::Unedited { .. }),
                "{query:?}"
            );
        }
        assert_eq!(parse("").goal(), "");
        for query in ["off", "Daily", "1h", "now"] {
            assert!(
                matches!(parse(query), PickerQuery::Filter { .. }),
                "{query:?}"
            );
            assert_eq!(parse(query).goal(), "Watch CI", "{query:?}");
        }
        // Real goals often contain a filter word.
        for query in ["Watch CI checks", "Stop flaky tests", "daily numbers"] {
            assert_eq!(parse(query), PickerQuery::Goal(query.into()));
        }
    }
}
