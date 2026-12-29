use super::SettingsTab;
use crate::app::MultibotView;
use crate::state::{MainSurface, SharedAppStore};
use crate::theme::{self, RADIUS_BUBBLE, RADIUS_CHIP};
use gpui_kit::base::Disableable;
use gpui_kit::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, TestSupportExt,
    component::{Sizable, button::Button, h_flex, switch::Switch, v_flex},
    div,
    prelude::FluentBuilder,
    px, relative,
};
use multibot_core::usage_limits::{PooledProviderQuota, pool_usage_limits};
use multibot_core::workspaces::now_unix_ms;
use multibot_proto::{ClientRequest, ProviderQuotaSnapshot, QuotaWindow, build_version};
use std::collections::{BTreeMap, BTreeSet};

/// What every host last answered, and which hosts still owe an answer.
#[derive(Debug, Default)]
pub(crate) struct UsageLimitsUi {
    by_host: BTreeMap<String, Vec<ProviderQuotaSnapshot>>,
    pending: BTreeSet<String>,
}

impl UsageLimitsUi {
    pub(crate) fn set_host(&mut self, host: &str, snapshots: Vec<ProviderQuotaSnapshot>) {
        self.pending.remove(host);
        self.by_host.insert(host.to_string(), snapshots);
    }

    pub(crate) fn forget_host(&mut self, host: &str) {
        self.pending.remove(host);
        self.by_host.remove(host);
    }
}

impl SharedAppStore {
    fn is_host_connected(&self, host: &str) -> bool {
        self.host_connections
            .get(host)
            .is_some_and(|entry| entry.connected)
    }

    /// A daemon from another build cannot decode these requests. It is about to be replaced.
    fn send_to_current_daemons(&self, request: &ClientRequest) -> Vec<String> {
        self.host_connections
            .iter()
            .filter(|(_, entry)| entry.daemon_version.as_deref() == Some(build_version()))
            .filter_map(|(host, entry)| {
                let tx = entry.daemon_tx.as_ref()?;
                tx.send(request.clone()).ok().map(|()| host.clone())
            })
            .collect()
    }

    pub(crate) fn pooled_usage_limits(&self, now_ms: u64) -> Vec<PooledProviderQuota> {
        let per_host: Vec<_> = self
            .usage_limits
            .by_host
            .iter()
            .filter(|(host, _)| self.is_host_connected(host))
            .map(|(host, snapshots)| {
                let mut snapshots = snapshots.clone();
                for snapshot in &mut snapshots {
                    let windows = std::mem::take(&mut snapshot.windows);
                    snapshot.windows = windows.into_iter().map(|w| w.as_of(now_ms)).collect();
                }
                (host.clone(), snapshots)
            })
            .collect();
        pool_usage_limits(&per_host)
    }

    fn is_reading_usage_limits(&self) -> bool {
        let mut pending = self.usage_limits.pending.iter();
        pending.any(|host| self.is_host_connected(host))
    }
}

fn format_duration(ms: u64) -> String {
    let minutes = (ms / 60_000).max(1);
    let (days, hours) = (minutes / 1440, minutes / 60);
    if days > 0 {
        format!("{days}d {}h", hours % 24)
    } else if hours > 0 {
        format!("{hours}h {}m", minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

fn reset_label(window: &QuotaWindow, now_ms: u64) -> Option<String> {
    match (window.resets_at_ms, window.resets_text.as_deref()) {
        (Some(at), _) => Some(format!(
            "Resets in {}",
            format_duration(at.saturating_sub(now_ms))
        )),
        (None, Some(text)) if text.starts_with("Reset") => Some(text.to_string()),
        (None, Some(text)) => Some(format!("Resets {text}")),
        (None, None) => None,
    }
}

fn bar_color(remaining_percent: f32) -> Hsla {
    if remaining_percent <= 10.0 {
        theme::accent_red()
    } else if remaining_percent <= 25.0 {
        theme::accent_amber()
    } else {
        theme::accent_blue()
    }
}

fn render_window(id: String, window: &QuotaWindow, now_ms: u64) -> AnyElement {
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .child(
                    div()
                        .text_color(theme::text_secondary())
                        .child(window.label.clone()),
                )
                .child(
                    div()
                        .text_color(theme::text_primary())
                        .child(format!("{:.0}% left", window.remaining_percent)),
                ),
        )
        .child(
            div()
                .id(SharedString::from(id))
                .test_support()
                .w_full()
                .h(px(6.0))
                .rounded(RADIUS_CHIP)
                .overflow_hidden()
                .bg(theme::border_subtle())
                .child(
                    div()
                        .h_full()
                        .w(relative(window.remaining_percent / 100.0))
                        .rounded(RADIUS_CHIP)
                        .bg(bar_color(window.remaining_percent)),
                ),
        )
        .when_some(reset_label(window, now_ms), |el, reset| {
            el.child(div().text_xs().text_color(theme::text_muted()).child(reset))
        })
        .into_any_element()
}

fn render_pool(index: usize, pool: &PooledProviderQuota, now_ms: u64) -> AnyElement {
    let quota = &pool.quota;
    let mut name = quota.agent.label().to_string();
    if quota.pool_label != name {
        name = format!("{name} · {}", quota.pool_label);
    }
    if let Some(plan) = &quota.plan_label {
        name = format!("{name} ({plan})");
    }
    let hosts = pool.hosts.iter().map(|host| {
        div()
            .px_2()
            .rounded(RADIUS_CHIP)
            .bg(theme::chip_bg())
            .text_xs()
            .text_color(theme::text_secondary())
            .child(host.clone())
    });
    let age = (quota.updated_at_ms > 0).then(|| {
        let age = format_duration(now_ms.saturating_sub(quota.updated_at_ms));
        format!("Read {age} ago")
    });
    v_flex()
        .id(SharedString::from(format!("usage-pool-{index}")))
        .test_support()
        .gap_3()
        .p_4()
        .rounded(RADIUS_BUBBLE)
        .bg(theme::bg_surface())
        .border_1()
        .border_color(theme::border_subtle())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme::text_primary())
                        .child(name),
                )
                .child(h_flex().flex_shrink_0().gap_1().children(hosts)),
        )
        .children(
            quota.windows.iter().enumerate().map(|(row, window)| {
                render_window(format!("usage-bar-{index}-{row}"), window, now_ms)
            }),
        )
        .when_some(quota.error.clone(), |el, error| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme::accent_amber())
                    .child(error),
            )
        })
        .when_some(age, |el, age| {
            el.child(div().text_xs().text_color(theme::text_muted()).child(age))
        })
        .into_any_element()
}

impl MultibotView {
    /// `Ctrl+K → Usage limits` and `/usage-limits`.
    pub(crate) fn open_usage_limits(&mut self, cx: &mut Context<Self>) {
        self.sidebar_state.rename = None;
        self.sidebar_state.new_workspace_draft = None;
        self.settings_tab = SettingsTab::Usage;
        self.set_main_surface(MainSurface::Settings);
        self.request_visible_usage_limits(cx);
    }

    pub(crate) fn is_usage_tab_visible(&self) -> bool {
        self.main_surface == MainSurface::Settings && self.settings_tab == SettingsTab::Usage
    }

    /// Asks every host once the tab shows. Nothing polls while it stays open.
    pub(crate) fn request_visible_usage_limits(&mut self, cx: &mut Context<Self>) {
        if self.is_usage_tab_visible() {
            self.request_usage_limits(false, cx);
        }
    }

    fn request_usage_limits(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if cx.has_global::<SharedAppStore>() {
            let store = cx.global_mut::<SharedAppStore>();
            let asked = store.send_to_current_daemons(&ClientRequest::GetUsageLimits { refresh });
            store.usage_limits.pending.extend(asked);
        }
        cx.notify();
    }

    pub(crate) fn set_allow_agent_usage_limits(&mut self, allow: bool, cx: &mut Context<Self>) {
        self.settings.allow_agent_usage_limits = allow;
        self.sync_settings_to_shared(cx);
        cx.global::<SharedAppStore>()
            .send_to_current_daemons(&ClientRequest::SetAgentUsageLimitsVisible { enabled: allow });
        let saved = match self.update_ui.settings_path_override.as_deref() {
            Some(path) => self.settings.save_to(path),
            None if self.is_disk_persistence_enabled(cx) => self.settings.save(),
            None => Ok(()),
        };
        if let Err(err) = saved {
            self.notice = Some(format!("Failed to save settings: {err}"));
        }
        cx.notify();
    }

    pub(super) fn render_usage_limits(&self, cx: &mut Context<Self>) -> AnyElement {
        let now_ms = now_unix_ms().max(0) as u64;
        let store = cx.global::<SharedAppStore>();
        let pools = store.pooled_usage_limits(now_ms);
        let reading = store.is_reading_usage_limits();
        let connected = store.host_connections.values().any(|entry| entry.connected);
        let status = if !pools.is_empty() {
            "Percent left in each subscription window."
        } else if reading {
            "Checking connected hosts…"
        } else if connected {
            "No subscription limits found yet. Claude shows up after its next reply."
        } else {
            "Connect a host to see its limits."
        };
        v_flex()
            .gap_5()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(status),
                    )
                    .child(
                        Button::new("usage-refresh")
                            .small()
                            .label(if reading { "Refreshing…" } else { "Refresh" })
                            .disabled(reading || !connected)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.request_usage_limits(true, cx)),
                            ),
                    ),
            )
            .children(
                pools
                    .iter()
                    .enumerate()
                    .map(|(index, pool)| render_pool(index, pool, now_ms)),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .p_4()
                    .rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .child("Allow agents to check remaining quota headroom"),
                            )
                            .child(div().text_xs().text_color(theme::text_secondary()).child(
                                "Agents on connected hosts can then run multibotd usage-limits.",
                            )),
                    )
                    .child(
                        Switch::new("allow-agent-usage-limits")
                            .accessibility_label("Allow agents to check remaining quota headroom")
                            .checked(self.settings.allow_agent_usage_limits)
                            .on_click(cx.listener(|this, allow: &bool, _, cx| {
                                this.set_allow_agent_usage_limits(*allow, cx)
                            })),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use multibot_proto::QuotaWindowKind;

    #[test]
    fn reset_labels_count_down_and_pass_provider_text_through() {
        let minute = 60_000;
        assert_eq!(format_duration(0), "1m");
        assert_eq!(format_duration(134 * minute), "2h 14m");
        assert_eq!(format_duration((3 * 1440 + 250) * minute), "3d 4h");

        let mut window = QuotaWindow::from_used("Weekly", QuotaWindowKind::Weekly, 5.0, None);
        assert_eq!(reset_label(&window, 0), None);
        window.resets_text = Some("2027-01-02 23:56 CET".into());
        assert_eq!(
            reset_label(&window, 0).as_deref(),
            Some("Resets 2027-01-02 23:56 CET")
        );
        window.resets_at_ms = Some(2 * minute);
        assert_eq!(
            reset_label(&window, minute).as_deref(),
            Some("Resets in 1m")
        );
        assert_eq!(
            reset_label(&window.as_of(2 * minute), 0).as_deref(),
            Some("Reset since the last reading")
        );
    }

    #[test]
    fn low_headroom_changes_the_bar_color() {
        assert_eq!(bar_color(93.0), theme::accent_blue());
        assert_eq!(bar_color(25.0), theme::accent_amber());
        assert_eq!(bar_color(10.0), theme::accent_red());
    }
}
