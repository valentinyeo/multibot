//! Which model ids belong to the same family, and which release of a family is the newest.
//!
//! Desktop, daemon and future clients all resolve an older model through here, so a chat never
//! shows one release and runs another.

use crate::{AgentKind, EffortLevel, ModelChoice};

const CLAUDE_FAMILIES: [&str; 4] = ["opus", "sonnet", "fable", "haiku"];

/// `orchestrator` comes first: `gemini-pro-orchestrator-neon` is not a Neon release.
const ANTIGRAVITY_FAMILIES: [&str; 5] = ["orchestrator", "neon", "carbon", "helium", "hydrogen"];

/// The family a model id, display name or bare alias belongs to.
///
/// Claude names must consist of the family and its version only, so a variant such as `opus[1m]`
/// or a gateway id is never swapped for a different model.
pub fn model_family(agent: AgentKind, raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    match agent {
        AgentKind::Claude => {
            let mut family = None;
            let parts = lower.split(['-', '.', ' ']).filter(|part| !part.is_empty());
            for (index, part) in parts.enumerate() {
                if index == 0 && part == "claude" {
                    continue;
                }
                if let Some(known) = CLAUDE_FAMILIES.into_iter().find(|known| *known == part) {
                    if family.replace(known).is_some() {
                        return None;
                    }
                } else if !part.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
            }
            family
        }
        AgentKind::Antigravity => ANTIGRAVITY_FAMILIES
            .into_iter()
            .find(|known| lower.contains(known)),
        AgentKind::Codex | AgentKind::Pi | AgentKind::Cursor | AgentKind::Shell => None,
    }
}

/// Splits `gemini-4-neon-high` or `Gemini 4 Neon (High)` into its model and effort.
pub fn strip_antigravity_effort_suffix(raw: &str) -> (&str, Option<EffortLevel>) {
    let raw = raw.trim();
    let body = raw.strip_suffix(')').unwrap_or(raw);
    let Some(at) = body.rfind(['-', ' ', '(']) else {
        return (raw, None);
    };
    let effort = match body[at + 1..].to_ascii_lowercase().as_str() {
        "low" => EffortLevel::Low,
        "medium" => EffortLevel::Medium,
        "high" => EffortLevel::High,
        "xhigh" => EffortLevel::Max,
        _ => return (raw, None),
    };
    let base = body[..at].trim_end_matches(['-', ' ', '(']);
    if base.is_empty() {
        (raw, None)
    } else {
        (base, Some(effort))
    }
}

/// Numeric version segments. A release date such as `20250929` is not part of the version.
fn model_version(id: &str) -> Vec<u32> {
    id.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| part.len() < 6)
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// Whether `candidate` is a later release of the same family. An id without a version is older
/// than every numbered release.
pub fn is_newer_model(agent: AgentKind, candidate: &str, current: &str) -> bool {
    model_family(agent, candidate)
        .is_some_and(|family| model_family(agent, current) == Some(family))
        && model_version(candidate) > model_version(current)
}

/// The newest id in `available_ids` from the family of `raw`.
///
/// Returns `raw` when nothing matches, and also when `raw` is newer than everything offered: the
/// catalog is a cache and may lag behind the model a chat already runs.
pub fn upgrade_model_id<'a, I>(agent: AgentKind, raw: &'a str, available_ids: I) -> &'a str
where
    I: IntoIterator<Item = &'a str>,
{
    let family = model_family(agent, raw);
    let wanted = if agent == AgentKind::Antigravity && family.is_some() {
        strip_antigravity_effort_suffix(raw).0
    } else {
        raw.trim()
    };
    let mut exact = None;
    let mut newest: Option<(Vec<u32>, &'a str)> = None;
    for id in available_ids {
        if exact.is_none() && id.eq_ignore_ascii_case(wanted) {
            exact = Some(id);
        }
        if family.is_some() && model_family(agent, id) == family {
            let version = model_version(id);
            // Strictly greater, so catalog order breaks a tie.
            if newest.as_ref().is_none_or(|(best, _)| version > *best) {
                newest = Some((version, id));
            }
        }
    }
    let Some((newest_version, newest)) = newest else {
        return exact.unwrap_or(raw);
    };
    let current = model_version(wanted);
    if current == newest_version {
        // The orchestrators carry no version, and each one is its own model.
        let fallback = if family == Some("orchestrator") {
            raw
        } else {
            newest
        };
        return exact.unwrap_or(fallback);
    }
    if !newest_version.is_empty() && current > newest_version {
        return raw;
    }
    newest
}

/// [`upgrade_model_id`] over the entries a host reported for `agent`.
pub fn upgrade_model_choice<'a>(
    agent: AgentKind,
    raw: &'a str,
    available: &'a [ModelChoice],
) -> &'a str {
    upgrade_model_id(
        agent,
        raw,
        available
            .iter()
            .filter(|entry| entry.agent == agent)
            .map(|entry| entry.id.as_str()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: [&str; 4] = [
        "claude-opus-5-6",
        "claude-fable-5-2",
        "claude-sonnet-5-6",
        "claude-haiku-5-5",
    ];
    const ANTIGRAVITY: [&str; 5] = [
        "gemini-5-neon",
        "gemini-5-carbon",
        "gemini-helium",
        "gemini-4-hydrogen",
        "gemini-pro-orchestrator-neon",
    ];

    #[test]
    fn families_cover_aliases_display_names_and_slugs() {
        for (agent, raw, family) in [
            (AgentKind::Claude, "opus", Some("opus")),
            (AgentKind::Claude, " Opus 5.5 ", Some("opus")),
            (AgentKind::Claude, "claude-opus-5-5", Some("opus")),
            (AgentKind::Claude, "claude-opus-4-6-20250929", Some("opus")),
            (AgentKind::Claude, "claude-sonnet-5-6", Some("sonnet")),
            (AgentKind::Claude, "Fable 5.2", Some("fable")),
            (AgentKind::Claude, "haiku", Some("haiku")),
            (AgentKind::Claude, "opus[1m]", None),
            (AgentKind::Claude, "opusplan", None),
            (AgentKind::Claude, "my-opus-proxy", None),
            (AgentKind::Claude, "anthropic/claude-opus-5-5", None),
            (AgentKind::Claude, "", None),
            (AgentKind::Antigravity, "gemini-4-neon-high", Some("neon")),
            (AgentKind::Antigravity, "Gemini 4 Neon", Some("neon")),
            (AgentKind::Antigravity, "neon", Some("neon")),
            (AgentKind::Antigravity, "gemini-4-carbon", Some("carbon")),
            (AgentKind::Antigravity, "gemini-helium", Some("helium")),
            (
                AgentKind::Antigravity,
                "gemini-4-hydrogen",
                Some("hydrogen"),
            ),
            (
                AgentKind::Antigravity,
                "gemini-pro-orchestrator-neon",
                Some("orchestrator"),
            ),
            (AgentKind::Antigravity, "claude-opus-5-5", None),
            (AgentKind::Codex, "opus", None),
            (AgentKind::Pi, "custom/neon", None),
        ] {
            assert_eq!(model_family(agent, raw), family, "{agent:?} {raw}");
        }
    }

    #[test]
    fn effort_suffix_splits_slugs_and_display_names() {
        for (raw, base, effort) in [
            (
                "gemini-5-neon-high",
                "gemini-5-neon",
                Some(EffortLevel::High),
            ),
            (
                "gemini-5-neon-xhigh",
                "gemini-5-neon",
                Some(EffortLevel::Max),
            ),
            (
                "gemini-4-carbon-low",
                "gemini-4-carbon",
                Some(EffortLevel::Low),
            ),
            (
                "Gemini 5 Neon (High)",
                "Gemini 5 Neon",
                Some(EffortLevel::High),
            ),
            (
                "Gemini 5 Neon Medium",
                "Gemini 5 Neon",
                Some(EffortLevel::Medium),
            ),
            ("gemini-5-neon", "gemini-5-neon", None),
            ("Orchestrator (Neon)", "Orchestrator (Neon)", None),
            ("high", "high", None),
            ("-high", "-high", None),
        ] {
            assert_eq!(
                strip_antigravity_effort_suffix(raw),
                (base, effort),
                "{raw}"
            );
        }
    }

    #[test]
    fn older_models_upgrade_to_the_newest_release_of_their_family() {
        for (raw, newest) in [
            ("claude-opus-5-5", "claude-opus-5-6"),
            ("Opus 5.5", "claude-opus-5-6"),
            ("opus", "claude-opus-5-6"),
            ("claude-opus-5", "claude-opus-5-6"),
            ("claude-opus-4-6-20250929", "claude-opus-5-6"),
            ("claude-sonnet-4-6", "claude-sonnet-5-6"),
            ("fable", "claude-fable-5-2"),
            ("claude-haiku-4-5-20251001", "claude-haiku-5-5"),
            ("CLAUDE-OPUS-5-6", "claude-opus-5-6"),
        ] {
            assert_eq!(upgrade_model_id(AgentKind::Claude, raw, CLAUDE), newest);
        }
        for (raw, newest) in [
            ("gemini-4-neon", "gemini-5-neon"),
            ("gemini-3-neon-high", "gemini-5-neon"),
            ("neon", "gemini-5-neon"),
            ("gemini-4-carbon", "gemini-5-carbon"),
            ("helium", "gemini-helium"),
            ("gemini-3-hydrogen", "gemini-4-hydrogen"),
            (
                "gemini-pro-orchestrator-neon",
                "gemini-pro-orchestrator-neon",
            ),
        ] {
            assert_eq!(
                upgrade_model_id(AgentKind::Antigravity, raw, ANTIGRAVITY),
                newest
            );
        }
    }

    #[test]
    fn numbered_releases_beat_aliases_dates_and_catalog_order() {
        assert_eq!(
            upgrade_model_id(
                AgentKind::Claude,
                "opus",
                [
                    "opus",
                    "claude-opus-5-20251101",
                    "claude-opus-5-6",
                    "claude-opus-5-5"
                ]
            ),
            "claude-opus-5-6"
        );
        assert_eq!(
            upgrade_model_id(AgentKind::Claude, "claude-opus-4-6", ["opus", "sonnet"]),
            "opus"
        );
    }

    #[test]
    fn unknown_newer_and_uncatalogued_models_stay_as_they_are() {
        for raw in ["my-proxy-model", "opus[1m]", "claude-opus-6"] {
            assert_eq!(upgrade_model_id(AgentKind::Claude, raw, CLAUDE), raw);
        }
        for raw in [
            "claude-opus-5-5",
            "gpt-oss-120b-medium",
            "gemini-pro-orchestrator",
            "gemini-6-neon-high",
        ] {
            assert_eq!(
                upgrade_model_id(AgentKind::Antigravity, raw, ANTIGRAVITY),
                raw
            );
        }
        assert_eq!(upgrade_model_id(AgentKind::Claude, "opus", []), "opus");
        assert_eq!(
            upgrade_model_id(AgentKind::Codex, "GPT-6.1-SOL", ["gpt-6.1-sol"]),
            "gpt-6.1-sol"
        );
    }

    #[test]
    fn choices_of_other_harnesses_never_match() {
        let choice = |agent, id: &str| ModelChoice {
            agent,
            id: id.into(),
            label: id.into(),
            is_default: false,
        };
        let available = [
            choice(AgentKind::Pi, "claude-opus-6"),
            choice(AgentKind::Claude, "claude-opus-5-6"),
        ];
        assert_eq!(
            upgrade_model_choice(AgentKind::Claude, "opus", &available),
            "claude-opus-5-6"
        );
        assert_eq!(
            upgrade_model_choice(AgentKind::Antigravity, "gemini-4-neon", &available),
            "gemini-4-neon"
        );
    }

    #[test]
    fn newer_means_a_later_release_of_the_same_family() {
        assert!(is_newer_model(AgentKind::Claude, "Opus 5.6", "Opus 5.5"));
        assert!(!is_newer_model(AgentKind::Claude, "opus", "Opus 5.5"));
        assert!(!is_newer_model(
            AgentKind::Claude,
            "claude-opus-5-6",
            "Opus 5.6"
        ));
        assert!(!is_newer_model(
            AgentKind::Claude,
            "claude-opus-5-6",
            "Fable 5.2"
        ));
        assert!(is_newer_model(
            AgentKind::Antigravity,
            "gemini-5-neon",
            "gemini-4-neon-high"
        ));
    }
}
