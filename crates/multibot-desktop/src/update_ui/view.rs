use super::*;

impl MultibotView {
    #[allow(dead_code)]
    pub(crate) fn set_update_state(&mut self, next: UpdateState, cx: &mut Context<Self>) {
        if self.update_ui.set_update_state(next) {
            cx.notify();
        }
    }

    pub(crate) fn persist_update_settings(&mut self, cx: &mut Context<Self>) {
        let settings = if cx.has_global::<SharedAppStore>() {
            let store = cx.global_mut::<SharedAppStore>();
            let was_in_sync = store.revision == self.sync.last_synced_revision;
            store.settings.dismissed_update_version =
                self.settings.dismissed_update_version.clone();
            let settings = store.settings.clone();
            let rev = store.bump_revision();
            if was_in_sync {
                self.sync.last_synced_revision = rev;
            } else {
                self.sync_from_shared_store(cx);
            }
            settings
        } else {
            self.settings.clone()
        };
        let _ = match self.update_ui.settings_path_override.as_deref() {
            Some(path) => settings.save_to(path),
            None if self.is_disk_persistence_enabled(cx) => settings.save(),
            None => Ok(()),
        };
    }

    pub(crate) fn dismiss_current_update(&mut self, cx: &mut Context<Self>) {
        let persisted = self
            .update_ui
            .dismiss_current_version(&mut self.settings)
            .is_some();
        if persisted {
            self.persist_update_settings(cx);
        }
        cx.notify();
    }

    fn is_update_busy(&self, cx: &Context<Self>) -> bool {
        self.updater.update_in_flight
            || cx
                .try_global::<SharedAppStore>()
                .is_some_and(|store| store.update_in_flight)
            || matches!(
                self.update_ui.state,
                UpdateState::Checking
                    | UpdateState::Downloading { .. }
                    | UpdateState::Verifying { .. }
                    | UpdateState::Applying { .. }
            )
    }

    pub(crate) fn trigger_update_check(&mut self, cx: &mut Context<Self>) {
        if self.is_update_busy(cx) {
            return;
        }
        self.update_ui.error_dismissed = false;
        self.update_ui.pending_action = Some(UpdateUiAction::CheckForUpdates);
        if self
            .dispatch_update_ui_action(UpdateUiAction::CheckForUpdates, cx)
            .is_err()
        {
            return;
        }
        self.update_ui.state = UpdateState::Checking;
        self.sync_update_state_to_shared(cx);
        self.notice = Some("Checking for updates...".to_string());
        cx.notify();
    }

    pub(crate) fn retry_update(&mut self, cx: &mut Context<Self>) {
        if self.is_update_busy(cx) {
            return;
        }
        self.update_ui.error_dismissed = false;
        if let Some(info) = self.update_ui.last_release.clone() {
            let ver = UpdateUiState::normalize_version(&info.version);
            let total = (info.asset.size_bytes > 0).then_some(info.asset.size_bytes);
            let action = UpdateUiAction::DownloadAndRestart(info);
            self.update_ui.pending_action = Some(action.clone());
            if self.dispatch_update_ui_action(action, cx).is_err() {
                return;
            }
            self.update_ui.state = UpdateState::Downloading {
                version: ver.clone(),
                bytes_done: 0,
                bytes_total: total,
            };
            self.sync_update_state_to_shared(cx);
            self.notice = Some(format!("Downloading Multibot v{ver}..."));
        } else {
            self.update_ui.pending_action = Some(UpdateUiAction::RetryUpdate);
            if self
                .dispatch_update_ui_action(UpdateUiAction::RetryUpdate, cx)
                .is_err()
            {
                return;
            }
            self.update_ui.state = UpdateState::Checking;
            self.sync_update_state_to_shared(cx);
            self.notice = Some("Checking for updates...".to_string());
        }
        cx.notify();
    }

    pub(crate) fn trigger_primary_update_action(&mut self, cx: &mut Context<Self>) {
        if self.is_update_busy(cx) {
            return;
        }
        match self.update_ui.state.clone() {
            UpdateState::Available(info) => {
                let ver = UpdateUiState::normalize_version(&info.version);
                self.update_ui.last_release = Some(info.clone());
                if UpdateUiState::is_version_dismissed(
                    &info.version,
                    self.settings.dismissed_update_version.as_deref(),
                ) {
                    self.settings.dismissed_update_version = None;
                    self.persist_update_settings(cx);
                }
                let total = (info.asset.size_bytes > 0).then_some(info.asset.size_bytes);
                let action = UpdateUiAction::DownloadAndRestart(info);
                self.update_ui.pending_action = Some(action.clone());
                if self.dispatch_update_ui_action(action, cx).is_err() {
                    return;
                }
                self.update_ui.state = UpdateState::Downloading {
                    version: ver.clone(),
                    bytes_done: 0,
                    bytes_total: total,
                };
                self.sync_update_state_to_shared(cx);
                self.notice = Some(format!("Downloading Multibot v{ver}..."));
                cx.notify();
            }
            UpdateState::ReadyToRestart(staged) => {
                let ver = UpdateUiState::normalize_version(&staged.version);
                let action = UpdateUiAction::ApplyAndRestart(staged);
                self.update_ui.pending_action = Some(action.clone());
                if self.dispatch_update_ui_action(action, cx).is_err() {
                    return;
                }
                self.update_ui.state = UpdateState::Applying {
                    version: ver.clone(),
                };
                self.sync_update_state_to_shared(cx);
                self.notice = Some(format!("Restarting to apply v{ver}..."));
                cx.notify();
            }
            UpdateState::Error {
                retryable: true, ..
            } => {
                self.retry_update(cx);
            }
            UpdateState::UpToDate => {
                let cur = UpdateUiState::normalize_version(multibot_proto::build_version());
                self.notice = Some(format!("Multibot v{cur} is up to date."));
                cx.notify();
            }
            UpdateState::Idle => {
                self.trigger_update_check(cx);
            }
            UpdateState::Checking
            | UpdateState::Downloading { .. }
            | UpdateState::Verifying { .. }
            | UpdateState::Applying { .. }
            | UpdateState::Error {
                retryable: false, ..
            } => {}
        }
    }

    fn render_ready_card_body(
        &self,
        version: &str,
        notes: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut card = v_flex()
            .id("update-card")
            .test_support()
            .w_full()
            .px_3()
            .py_2p5()
            .gap_2()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_1()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded(RADIUS_CHIP)
                                    .bg(theme::accent_green()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_primary())
                                    .child(UpdateUiState::ready_headline(version)),
                            ),
                    )
                    .child(
                        Button::new("update-dismiss-x")
                            .xsmall()
                            .ghost()
                            .rounded(RADIUS_CHIP)
                            .icon(lucide_icon(icons::X, 12.0))
                            .accessibility_label("Dismiss update")
                            .tooltip("Dismiss update")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.dismiss_current_update(cx);
                                this.focus_active_surface_default(window, cx);
                            })),
                    ),
            );

        let visible_notes = self.update_ui.visible_notes(notes);
        if !visible_notes.is_empty() {
            let mut notes_box = v_flex().id("update-notes-list").test_support().gap_0p5();
            for note in visible_notes {
                notes_box = notes_box.child(
                    div()
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .child(format!("• {note}")),
                );
            }
            if UpdateUiState::has_more_notes(notes) {
                let toggle_label = if self.update_ui.notes_expanded {
                    "Show less"
                } else {
                    "Show more"
                };
                notes_box = notes_box.child(
                    Button::new("update-notes-toggle-btn")
                        .xsmall()
                        .ghost()
                        .label(toggle_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_ui.toggle_notes_expanded();
                            cx.notify();
                        })),
                );
            }
            card = card.child(notes_box);
        }

        card = card.child(
            h_flex()
                .items_center()
                .gap_1p5()
                .pt_0p5()
                .child(
                    Button::new("update-primary-btn")
                        .xsmall()
                        .primary()
                        .rounded(RADIUS_CHIP)
                        .label(format!(
                            "Update to v{}",
                            UpdateUiState::normalize_version(version)
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trigger_primary_update_action(cx);
                            this.focus_active_surface_default(window, cx);
                        })),
                )
                .child(
                    Button::new("update-later-btn")
                        .xsmall()
                        .ghost()
                        .rounded(RADIUS_CHIP)
                        .label("Later")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_current_update(cx);
                            this.focus_active_surface_default(window, cx);
                        })),
                ),
        );

        card.into_any_element()
    }

    pub(crate) fn render_update_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (label, busy) = match &self.update_ui.state {
            UpdateState::Available(info) => (
                format!(
                    "Update to v{}",
                    UpdateUiState::normalize_version(&info.version)
                ),
                false,
            ),
            UpdateState::ReadyToRestart(staged) => (
                format!(
                    "Update to v{}",
                    UpdateUiState::normalize_version(&staged.version)
                ),
                false,
            ),
            UpdateState::Downloading {
                bytes_done,
                bytes_total,
                ..
            } => (
                UpdateUiState::download_progress(*bytes_done, *bytes_total)
                    .map(|(_, pct)| format!("Downloading... {pct}%"))
                    .unwrap_or_else(|| "Downloading...".to_string()),
                true,
            ),
            UpdateState::Verifying { .. } => ("Verifying...".to_string(), true),
            UpdateState::Applying { .. } => ("Installing & restarting...".to_string(), true),
            _ => return None,
        };
        Some(
            Button::new("update-header-btn")
                .xsmall()
                .primary()
                .rounded(RADIUS_CHIP)
                .label(label)
                .disabled(busy)
                .tooltip("Download, verify, install, and restart Multibot")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.trigger_primary_update_action(cx);
                    this.focus_active_surface_default(window, cx);
                }))
                .into_any_element(),
        )
    }

    /// Sidebar update card rendered directly above `#gpu-status-card`.
    /// Uses `self.sidebar_state.is_shown()` and `self.settings.sidebar_mode` (M4-parallel safe).
    pub(crate) fn render_update_card(
        &self,
        in_settings: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let visible = self.update_ui.is_card_visible(
            if in_settings {
                SidebarMode::Open
            } else {
                self.settings.sidebar_mode
            },
            in_settings || self.sidebar_state.is_shown(),
            if in_settings {
                None
            } else {
                self.settings.dismissed_update_version.as_deref()
            },
        );
        if !visible {
            return None;
        }

        match &self.update_ui.state {
            UpdateState::Available(info) => {
                Some(self.render_ready_card_body(&info.version, &info.notes, cx))
            }
            UpdateState::ReadyToRestart(staged) => {
                Some(self.render_ready_card_body(&staged.version, &staged.notes, cx))
            }
            UpdateState::Downloading {
                version,
                bytes_done,
                bytes_total,
            } => {
                let progress = UpdateUiState::download_progress(*bytes_done, *bytes_total);
                let fill_frac = progress.map(|(f, _)| f).unwrap_or(0.25);
                let mut header = h_flex().justify_between().items_center().gap_1().child(
                    div()
                        .text_xs()
                        .text_color(theme::text_primary())
                        .child(UpdateUiState::downloading_headline(version)),
                );
                if let Some((_, pct)) = progress {
                    header = header.child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(format!("{pct}%")),
                    );
                }
                let card = v_flex()
                    .id("update-card")
                    .test_support()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2()
                    .rounded(RADIUS_ROW)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(header)
                    .child(
                        div()
                            .id("update-progress-track")
                            .test_support()
                            .w_full()
                            .h(px(4.0))
                            .rounded(RADIUS_CHIP)
                            .bg(theme::bg_hover())
                            .overflow_hidden()
                            .child(
                                div()
                                    .id("update-progress-fill")
                                    .h_full()
                                    .w(relative(fill_frac))
                                    .rounded(RADIUS_CHIP)
                                    .bg(theme::accent_blue()),
                            ),
                    );
                Some(card.into_any_element())
            }
            UpdateState::Verifying { version } | UpdateState::Applying { version } => {
                let applying = matches!(self.update_ui.state, UpdateState::Applying { .. });
                let card =
                    v_flex()
                        .id("update-card")
                        .test_support()
                        .w_full()
                        .px_3()
                        .py_2p5()
                        .gap_1()
                        .rounded(RADIUS_ROW)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(div().text_xs().text_color(theme::text_primary()).child(
                            if applying {
                                "Installing & restarting...".to_string()
                            } else {
                                UpdateUiState::verifying_headline(version)
                            },
                        ))
                        .child(div().text_xs().text_color(theme::text_muted()).child(
                            if applying {
                                "Multibot will reopen automatically"
                            } else {
                                "Checking package integrity"
                            },
                        ));
                Some(card.into_any_element())
            }
            UpdateState::Error { message, retryable } => {
                let mut actions = h_flex().items_center().gap_1p5().pt_0p5();
                if *retryable {
                    actions = actions.child(
                        Button::new("update-retry-btn")
                            .xsmall()
                            .primary()
                            .rounded(RADIUS_CHIP)
                            .label("Retry")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.retry_update(cx);
                                this.focus_active_surface_default(window, cx);
                            })),
                    );
                }
                actions = actions.child(
                    Button::new("update-error-dismiss-btn")
                        .xsmall()
                        .ghost()
                        .rounded(RADIUS_CHIP)
                        .label("Dismiss")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_current_update(cx);
                            this.focus_active_surface_default(window, cx);
                        })),
                );

                let card = v_flex()
                    .id("update-card")
                    .test_support()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2()
                    .rounded(RADIUS_ROW)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::accent_amber())
                                    .child("Update failed"),
                            )
                            .child(
                                Button::new("update-dismiss-x")
                                    .xsmall()
                                    .ghost()
                                    .rounded(RADIUS_CHIP)
                                    .icon(lucide_icon(icons::X, 12.0))
                                    .accessibility_label("Dismiss update")
                                    .tooltip("Dismiss update")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.dismiss_current_update(cx);
                                        this.focus_active_surface_default(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(UpdateUiState::error_detail(message)),
                    )
                    .child(actions);
                Some(card.into_any_element())
            }
            UpdateState::Idle | UpdateState::Checking | UpdateState::UpToDate => None,
        }
    }

    /// `Ctrl+K` commands contributed by the updater module.
    pub(crate) fn update_palette_commands(&self) -> Vec<PaletteEntry> {
        self.update_ui
            .palette_entries(multibot_proto::build_version())
    }

    /// Handles `Ctrl+K` updater command invocations.
    pub(crate) fn execute_update_palette_command(
        &mut self,
        cmd_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd_id {
            PALETTE_CMD_UPDATE_CHECK => {
                self.trigger_update_check(cx);
                true
            }
            PALETTE_CMD_UPDATE_ACTION => {
                self.trigger_primary_update_action(cx);
                true
            }
            PALETTE_CMD_UPDATE_RESTART => {
                if self.is_update_busy(cx) {
                    return true;
                }
                self.update_ui.pending_action = Some(UpdateUiAction::RestartApp);
                if self
                    .dispatch_update_ui_action(UpdateUiAction::RestartApp, cx)
                    .is_err()
                {
                    return true;
                }
                self.notice = Some("Restarting Multi Bot...".to_string());
                cx.notify();
                true
            }
            PALETTE_CMD_UPDATE_CHANGELOG => {
                self.close_palette();
                self.active_modal = crate::state::ActiveModal::Changelog;
                cx.notify();
                true
            }
            _ => false,
        }
    }
}
