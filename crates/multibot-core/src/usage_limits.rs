//! Combines the subscription quotas several hosts report into one list of accounts.

use multibot_proto::{AgentKind, ProviderQuotaSnapshot, QuotaWindow};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// One quota pool of one account, and every host that is signed in to it.
#[derive(Debug, Clone, PartialEq)]
pub struct PooledProviderQuota {
    pub quota: ProviderQuotaSnapshot,
    pub hosts: Vec<String>,
}

/// Merges readings of the same account and pool, and keeps different accounts apart.
///
/// The freshest reading of each window wins, because one snapshot can carry windows of different
/// ages. An older snapshot only adds or replaces a window that still has a reset time ahead of it.
/// A host that cannot name its account keeps its own row: a false match would hide an account that
/// has run out.
pub fn pool_usage_limits(
    per_host: &[(String, Vec<ProviderQuotaSnapshot>)],
) -> Vec<PooledProviderQuota> {
    // The last part is the account, or the host when the account is unknown.
    type PoolKey<'a> = (AgentKind, &'a str, Result<&'a str, &'a str>);
    let mut pools: BTreeMap<PoolKey, Vec<(&str, &ProviderQuotaSnapshot)>> = BTreeMap::new();
    for (host, snapshots) in per_host {
        for snapshot in snapshots {
            let account = snapshot.account_key.as_deref().ok_or(host.as_str());
            pools
                .entry((snapshot.agent, snapshot.pool_label.as_str(), account))
                .or_default()
                .push((host.as_str(), snapshot));
        }
    }
    pools
        .into_values()
        .filter_map(|mut readings| {
            let mut hosts: Vec<String> = Vec::new();
            for (host, _) in &readings {
                if !hosts.iter().any(|known| known == host) {
                    hosts.push((*host).to_string());
                }
            }
            readings.sort_by_key(|(_, snapshot)| Reverse(snapshot.updated_at_ms));
            let mut readings = readings.into_iter().map(|(_, snapshot)| snapshot);
            let mut quota = readings.next()?.clone();
            let read_at = |window: &QuotaWindow, snapshot: &ProviderQuotaSnapshot| {
                window.read_at_ms.unwrap_or(snapshot.updated_at_ms)
            };
            let mut ages: Vec<u64> = quota.windows.iter().map(|w| read_at(w, &quota)).collect();
            for older in readings {
                for window in older.windows.iter().filter(|w| w.resets_at_ms.is_some()) {
                    let at = read_at(window, older);
                    match quota.windows.iter().position(|w| w.label == window.label) {
                        Some(index) if at > ages[index] => {
                            quota.windows[index] = window.clone();
                            ages[index] = at;
                        }
                        Some(_) => {}
                        None => {
                            quota.windows.push(window.clone());
                            ages.push(at);
                        }
                    }
                }
            }
            quota.windows.sort_by_key(|window| window.window_kind);
            Some(PooledProviderQuota { quota, hosts })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use multibot_proto::QuotaWindowKind;

    fn reading(
        agent: AgentKind,
        account: Option<&str>,
        updated_at_ms: u64,
        windows: Vec<QuotaWindow>,
    ) -> ProviderQuotaSnapshot {
        ProviderQuotaSnapshot {
            agent,
            pool_label: agent.label().into(),
            account_key: account.map(Into::into),
            plan_label: None,
            windows,
            updated_at_ms,
            source: "test".into(),
            error: None,
        }
    }

    fn five_hour(used: f32) -> QuotaWindow {
        QuotaWindow::from_used("5-hour", QuotaWindowKind::FiveHour, used, Some(9_000))
    }

    fn weekly(used: f32) -> QuotaWindow {
        QuotaWindow::from_used("Weekly", QuotaWindowKind::Weekly, used, Some(90_000))
    }

    #[test]
    fn one_account_on_two_hosts_is_one_row_with_the_freshest_numbers() {
        let pooled = pool_usage_limits(&[
            (
                "Contabo".into(),
                vec![reading(
                    AgentKind::Codex,
                    Some("a"),
                    10,
                    vec![five_hour(20.0)],
                )],
            ),
            (
                "Hetzner".into(),
                vec![reading(
                    AgentKind::Codex,
                    Some("a"),
                    20,
                    vec![five_hour(60.0)],
                )],
            ),
        ]);
        assert_eq!(pooled.len(), 1);
        assert_eq!(pooled[0].hosts, ["Contabo", "Hetzner"]);
        assert_eq!(pooled[0].quota.windows, [five_hour(60.0)]);
        assert_eq!(pooled[0].quota.updated_at_ms, 20);
    }

    #[test]
    fn different_accounts_pools_and_providers_stay_apart() {
        let mut other_pool = reading(AgentKind::Codex, Some("a"), 10, vec![weekly(1.0)]);
        other_pool.pool_label = "Codex Spark".into();
        let pooled = pool_usage_limits(&[
            (
                "Contabo".into(),
                vec![
                    reading(AgentKind::Codex, Some("a"), 10, vec![weekly(1.0)]),
                    other_pool,
                    reading(AgentKind::Claude, Some("a"), 10, vec![weekly(1.0)]),
                ],
            ),
            (
                "Hetzner".into(),
                vec![reading(AgentKind::Codex, Some("b"), 10, vec![weekly(1.0)])],
            ),
        ]);
        assert_eq!(pooled.len(), 4);
        assert_eq!(pooled[0].quota.agent, AgentKind::Claude);
        assert!(pooled.iter().all(|pool| pool.hosts.len() == 1));
    }

    #[test]
    fn hosts_that_cannot_name_their_account_are_never_merged() {
        let unknown = || vec![reading(AgentKind::Antigravity, None, 10, vec![weekly(1.0)])];
        let pooled =
            pool_usage_limits(&[("Contabo".into(), unknown()), ("Hetzner".into(), unknown())]);
        assert_eq!(pooled.len(), 2);
    }

    #[test]
    fn an_older_reading_only_adds_a_missing_window_that_has_not_reset() {
        let fresh = reading(AgentKind::Claude, Some("a"), 20, vec![weekly(18.0)]);
        let older = |window| reading(AgentKind::Claude, Some("a"), 10, vec![window, weekly(5.0)]);
        let pool = |window| {
            pool_usage_limits(&[
                ("Contabo".into(), vec![older(window)]),
                ("Hetzner".into(), vec![fresh.clone()]),
            ])
            .remove(0)
            .quota
            .windows
        };
        assert_eq!(pool(five_hour(40.0)), [five_hour(40.0), weekly(18.0)]);
        assert_eq!(pool(five_hour(40.0).as_of(9_000)), [weekly(18.0)]);
    }

    #[test]
    fn a_window_carried_into_a_newer_snapshot_loses_to_a_later_reading() {
        let mut carried = five_hour(10.0);
        carried.read_at_ms = Some(10);
        let pooled = pool_usage_limits(&[
            (
                "Contabo".into(),
                vec![reading(
                    AgentKind::Claude,
                    Some("a"),
                    30,
                    vec![carried, weekly(18.0)],
                )],
            ),
            (
                "Hetzner".into(),
                vec![reading(
                    AgentKind::Claude,
                    Some("a"),
                    20,
                    vec![five_hour(90.0), weekly(5.0)],
                )],
            ),
        ]);
        assert_eq!(pooled[0].quota.windows, [five_hour(90.0), weekly(18.0)]);
    }

    #[test]
    fn a_failed_reading_never_replaces_real_numbers() {
        let mut failed = reading(AgentKind::Codex, Some("a"), 0, Vec::new());
        failed.error = Some("timed out".into());
        let pooled = pool_usage_limits(&[
            ("Contabo".into(), vec![failed]),
            (
                "Hetzner".into(),
                vec![reading(AgentKind::Codex, Some("a"), 5, vec![weekly(3.0)])],
            ),
        ]);
        assert_eq!(pooled[0].quota.error, None);
        assert_eq!(pooled[0].quota.windows, [weekly(3.0)]);
    }
}
