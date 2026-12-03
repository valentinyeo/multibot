//! Settings -> Workspaces: the inspected workspace's Chrome profile, the Google account
//! signed into it, and the switch between the shared and a dedicated profile (MBRU-369).
use super::workspaces::card;
use crate::app::MultibotView;
use crate::theme::{self, RADIUS_CHIP};
use gpui_kit::{
    Context, InteractiveElement, IntoElement, ParentElement, Styled, TestSupportExt,
    component::{Sizable, button::Button, h_flex},
    div,
};
use multibot_core::browser_pane::read_profile_account_label;
use multibot_core::workspaces::Workspace;
use std::path::PathBuf;

impl MultibotView {
    /// Reads the inspected workspace's signed-in account once and caches it, so render
    /// never touches disk. Leaving the tab drops the cache; coming back reads again.
    pub(crate) fn sync_settings_browser_profile_cache(&mut self) {
        if !self.settings_workspace_inputs_mounted() {
            if !self.settings_workspaces.profile_accounts.is_empty() {
                self.settings_workspaces.profile_accounts.clear();
            }
            return;
        }
        let Some(id) = self.settings_real_selection() else {
            return;
        };
        let spec = self.browser_profile_spec_for_workspace(&id);
        if self.settings_workspaces.profile_accounts.contains_key(&spec) {
            return;
        }
        let account = self
            .settings_browser_profile_root()
            .and_then(|root| read_profile_account_label(&spec.profile_path(&root)));
        self.settings_workspaces.profile_accounts.insert(spec, account);
    }

    #[cfg(test)]
    fn settings_browser_profile_root(&self) -> Option<PathBuf> {
        self.settings_workspaces.browser_profile_root_override.clone()
    }

    #[cfg(all(windows, not(test)))]
    fn settings_browser_profile_root(&self) -> Option<PathBuf> {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|roaming| multibot_core::browser_pane::browser_profile_root(&roaming))
    }

    #[cfg(all(not(windows), not(test)))]
    fn settings_browser_profile_root(&self) -> Option<PathBuf> {
        None
    }

    /// The cached Google account for the workspace's current profile.
    fn settings_browser_profile_account(&self, workspace_id: &str) -> Option<&str> {
        let spec = self.browser_profile_spec_for_workspace(workspace_id);
        self.settings_workspaces
            .profile_accounts
            .get(&spec)?
            .as_deref()
    }

    /// The card's status line: which profile the workspace uses and who is signed in.
    pub(crate) fn settings_browser_profile_status(&self, ws: &Workspace) -> String {
        let account = self.settings_browser_profile_account(&ws.id);
        match (ws.own_browser_profile, account) {
            (true, Some(account)) => format!("Dedicated profile · Signed in as {account}"),
            (true, None) => "Dedicated profile · Not signed in yet".into(),
            (false, Some(account)) => format!("Shared profile · Signed in as {account}"),
            (false, None) => "Shared profile · Uses your default Multibot browser".into(),
        }
    }

    pub(crate) fn render_settings_workspace_browser_profile(
        &self,
        ws: &Workspace,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let own = ws.own_browser_profile;
        let signed_in = self.settings_browser_profile_account(&ws.id).is_some();
        let status = self.settings_browser_profile_status(ws);
        let note = if own {
            "Sessions in this workspace automatically open this isolated Chrome profile."
        } else {
            "Use a dedicated profile to sign into a separate Chrome account for this workspace."
        };
        let toggle_id = ws.id.clone();
        let signin_id = ws.id.clone();
        card()
            .id("settings-ws-browser-profile")
            .test_support()
            .child(
                div()
                    .text_sm()
                    .text_color(theme::text_primary())
                    .child("Browser profile"),
            )
            .child(
                div()
                    .id("settings-ws-browser-profile-status")
                    .test_support()
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .child(status),
            )
            .child(div().text_xs().text_color(theme::text_muted()).child(note))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Button::new("settings-ws-browser-profile-toggle")
                            .small()
                            .rounded(RADIUS_CHIP)
                            .label(if own {
                                "Use shared profile"
                            } else {
                                "Use dedicated profile"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_workspace_own_browser_profile(&toggle_id, !own, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-ws-browser-signin")
                            .small()
                            .rounded(RADIUS_CHIP)
                            .label(if signed_in {
                                "Switch Google account"
                            } else {
                                "Sign in to Google"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_settings_workspace_browser_signin(
                                    &signin_id, window, cx,
                                );
                            })),
                    ),
            )
    }
}
