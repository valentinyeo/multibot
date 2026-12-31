use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::theme::{self, RADIUS_BUBBLE};
use gpui_kit::base::{Disableable, FocusTrapElement};
use gpui_kit::{
    Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window,
    component::{
        Selectable, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        switch::Switch,
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::voice::VoiceProvider;
use multibot_core::workspaces::SmartSection;
use multibot_core::{MultibotSettings, SshHostConfig, ThemePreference};
use multibot_gpu::GpuPreference;

#[path = "settings_usage.rs"]
pub(crate) mod usage;
#[path = "settings_workspaces.rs"]
pub(crate) mod workspaces;
#[path = "settings_workspace_browser.rs"]
mod workspace_browser;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsTab {
    #[default]
    General,
    Account,
    Voice,
    Hosts,
    Workspaces,
    Usage,
    Gpu,
    Shortcuts,
    Updates,
}

impl SettingsTab {
    const ALL: [Self; 9] = [
        Self::General,
        Self::Account,
        Self::Voice,
        Self::Hosts,
        Self::Workspaces,
        Self::Usage,
        Self::Gpu,
        Self::Shortcuts,
        Self::Updates,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::General => "settings-tab-general",
            Self::Account => "settings-tab-account",
            Self::Voice => "settings-tab-voice",
            Self::Hosts => "settings-tab-hosts",
            Self::Workspaces => "settings-tab-workspaces",
            Self::Usage => "settings-tab-usage",
            Self::Gpu => "settings-tab-gpu",
            Self::Shortcuts => "settings-tab-shortcuts",
            Self::Updates => "settings-tab-updates",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Account => "Account",
            Self::Voice => "Voice",
            Self::Hosts => "Hosts",
            Self::Workspaces => "Workspaces",
            Self::Usage => "Usage",
            Self::Gpu => "GPU & Performance",
            Self::Shortcuts => "Shortcuts",
            Self::Updates => "Updates",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::General => "Composer preferences and queued message delivery.",
            Self::Account => "Sign in at account.multiprompt.dev and sync your voice key.",
            Self::Voice => {
                "Deepgram or Cohere Transcribe 2 dictation. Your legacy settings stay untouched."
            }
            Self::Hosts => "Connect locally or over SSH. Your legacy app stays untouched.",
            Self::Workspaces => "Drag to reorder splits and sidebar. Changes sync to Android.",
            Self::Usage => "Pooled 5-hour and weekly headroom across connected hosts",
            Self::Gpu => "Keep rendering efficient. Auto never selects NVIDIA.",
            Self::Shortcuts => "The complete Multibot keyboard reference.",
            Self::Updates => "Windows releases arrive here automatically.",
        }
    }
}

impl MultibotView {
    pub(crate) fn active_gpu_summary(&self) -> (String, bool) {
        if let Some(ref gpu) = self.gpu_report.active {
            let safe = !gpu.is_nvidia();
            (gpu.badge_label(), safe)
        } else {
            #[cfg(target_os = "windows")]
            {
                ("DXGI report pending (relaunch to verify)".into(), false)
            }
            #[cfg(not(target_os = "windows"))]
            {
                (
                    format!(
                        "Non-Windows host (policy: {})",
                        self.settings.gpu.env_mode_value()
                    ),
                    true,
                )
            }
        }
    }

    pub(crate) fn set_gpu_preference(&mut self, pref: GpuPreference, cx: &mut Context<Self>) {
        self.settings.gpu = pref;
        self.sync_settings_to_shared(cx);
        if self.is_disk_persistence_enabled(cx) {
            match self.settings.save() {
                Ok(()) => {
                    self.notice = Some(format!(
                        "Saved GPU policy to {} — restart Multibot to apply.",
                        MultibotSettings::settings_path().display()
                    ));
                }
                Err(err) => {
                    self.notice = Some(format!("Failed to save settings: {err}"));
                }
            }
        } else {
            self.notice = Some("Updated GPU policy — restart Multibot to apply.".into());
        }
        cx.notify();
    }

    /// `Ctrl+K → Theme: …`: repaints every window now and remembers the choice.
    pub(crate) fn set_theme_preference(
        &mut self,
        preference: ThemePreference,
        system: gpui_kit::WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        self.settings.theme = preference;
        theme::apply_theme_preference(preference, system, cx);
        self.share_and_save_settings(cx);
    }

    /// Hands changed settings to every open window and writes them to disk.
    fn share_and_save_settings(&mut self, cx: &mut Context<Self>) {
        self.sync_settings_to_shared(cx);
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

    /// Saves the choice and adds or removes the tray icon right away.
    pub(crate) fn set_keep_running_in_tray(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.settings.keep_running_in_tray = keep;
        self.share_and_save_settings(cx);
        #[cfg(windows)]
        crate::windows_tray::sync_icon(cx);
    }

    pub(crate) fn set_fold_old_background_updates(&mut self, fold: bool, cx: &mut Context<Self>) {
        self.settings.fold_old_background_updates = fold;
        self.share_and_save_settings(cx);
    }

    pub(crate) fn set_show_sidebar_groups(&mut self, show: bool, cx: &mut Context<Self>) {
        self.settings.show_sidebar_groups = show;
        self.reset_list_order(cx);
        self.share_and_save_settings(cx);
    }

    /// Turning this on keeps the user's chosen sections, or shows all three when none is chosen.
    pub(crate) fn set_all_sidebar_smart_sections(&mut self, on: bool, cx: &mut Context<Self>) {
        let settings = &mut self.settings;
        settings.all_sidebar_smart_sections = on;
        if on
            && !settings.all_sidebar_section_unread
            && !settings.all_sidebar_section_proactive
            && !settings.all_sidebar_section_idle
        {
            settings.all_sidebar_section_unread = true;
            settings.all_sidebar_section_proactive = true;
            settings.all_sidebar_section_idle = true;
        }
        self.sidebar_state.pinned_smart_section = None;
        self.reset_list_order(cx);
        self.share_and_save_settings(cx);
    }

    /// Showing a section while Smart sections is off turns on that section alone. Hiding the
    /// last one turns Smart sections off.
    pub(crate) fn set_smart_section_shown(
        &mut self,
        section: SmartSection,
        shown: bool,
        cx: &mut Context<Self>,
    ) {
        if section == SmartSection::Active {
            return;
        }
        let settings = &mut self.settings;
        if shown && !settings.all_sidebar_smart_sections {
            settings.all_sidebar_section_unread = false;
            settings.all_sidebar_section_proactive = false;
            settings.all_sidebar_section_idle = false;
            settings.all_sidebar_smart_sections = true;
        }
        match section {
            SmartSection::Unread => settings.all_sidebar_section_unread = shown,
            SmartSection::Proactive => settings.all_sidebar_section_proactive = shown,
            SmartSection::Idle => settings.all_sidebar_section_idle = shown,
            SmartSection::Active => {}
        }
        if !settings.all_sidebar_section_unread
            && !settings.all_sidebar_section_proactive
            && !settings.all_sidebar_section_idle
        {
            settings.all_sidebar_smart_sections = false;
        }
        self.sidebar_state.pinned_smart_section = None;
        self.reset_list_order(cx);
        self.share_and_save_settings(cx);
    }

    fn render_smart_sections_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let config = self.settings.all_sidebar_smart_sections_config();
        let mut card = v_flex()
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
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().text_sm().child("Smart sections in All"))
                            .child(div().text_xs().text_color(theme::text_secondary()).child(
                                "Split the All sidebar into collapsible Unread, Active, Proactive, and 24h Idle sections.",
                            )),
                    )
                    .child(
                        Switch::new("all-sidebar-smart-sections")
                            .accessibility_label("Smart sections in All")
                            .checked(config.enabled)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.set_all_sidebar_smart_sections(*on, cx)
                            })),
                    ),
            );
        for (id, label, section) in [
            (
                "all-sidebar-section-unread",
                "Unread section",
                SmartSection::Unread,
            ),
            (
                "all-sidebar-section-proactive",
                "Proactive section",
                SmartSection::Proactive,
            ),
            (
                "all-sidebar-section-idle",
                "Idle section (24h+)",
                SmartSection::Idle,
            ),
        ] {
            card = card.child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_4()
                    .child(div().text_sm().child(label))
                    .child(
                        Switch::new(id)
                            .accessibility_label(label)
                            .checked(config.shows(section))
                            .on_click(cx.listener(move |this, shown: &bool, _, cx| {
                                this.set_smart_section_shown(section, *shown, cx)
                            })),
                    ),
            );
        }
        card
    }

    pub(crate) fn add_ssh_host_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.inputs.host_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let (user, host_port) = match trimmed.split_once('@') {
            Some((u, hp)) => (u.trim().to_string(), hp.trim()),
            None => (String::new(), trimmed),
        };
        let (hostname, port) = match host_port.rsplit_once(':') {
            Some((h, p)) => (h.trim().to_string(), p.trim().parse::<u16>().unwrap_or(22)),
            None => (host_port.to_string(), 22),
        };
        if hostname.is_empty() {
            return;
        }
        let host = SshHostConfig {
            name: hostname.clone(),
            hostname,
            user,
            port,
            identity_file: None,
        };
        self.settings.merge_hosts(vec![host]);
        self.sync_settings_to_shared(cx);
        if self.is_disk_persistence_enabled(cx) {
            let _ = self.settings.save();
            self.auto_connect_configured_hosts(cx);
        }
        self.inputs.host_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.notice = Some("SSH host added.".into());
        cx.notify();
    }

    pub(crate) fn set_local_host_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.enable_local_host = enabled;
        self.sync_settings_to_shared(cx);
        if enabled {
            if let Some(bin) = Self::find_local_daemon() {
                let target = multibot_core::DaemonTarget::local(bin, &self.settings);
                self.connect_to_target("localhost".into(), target, cx);
            } else {
                self.notice =
                    Some("No local multibotd found. Add a remote SSH host below.".into());
            }
        } else {
            Self::disconnect_host_on_app("localhost", cx);
        }
        let saved = match self.update_ui.settings_path_override.as_deref() {
            Some(path) => self.settings.save_to(path),
            None if self.is_disk_persistence_enabled(cx) => self.settings.save(),
            None => Ok(()),
        };
        if let Err(err) = saved {
            self.notice = Some(format!("Failed to save settings: {err}"));
        }
        self.sync_from_shared_store(cx);
        cx.notify();
    }

    fn save_local_projects_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.inputs.local_projects_dir_input.clone();
        let raw = input.read(cx).value().to_string();
        let dir = match multibot_core::normalize_local_projects_dir(&raw) {
            Ok(dir) => dir,
            Err(err) => {
                self.notice = Some(err.to_string());
                cx.notify();
                return;
            }
        };
        input.update(cx, |state, cx| {
            state.set_value(dir.clone().unwrap_or_default(), window, cx);
        });
        self.notice = Some("Local projects folder saved.".into());
        // Restarting the daemon interrupts local chats, so only a real change may do it.
        if dir != self.settings.local_projects_dir {
            self.settings.local_projects_dir = dir;
            self.save_general_preferences(cx);
            self.apply_local_projects_dir(cx);
        }
        cx.notify();
    }

    /// Restarts the local daemon with the current projects folder. If the user disconnected it,
    /// only its next connect changes.
    fn apply_local_projects_dir(&mut self, cx: &mut Context<Self>) {
        let store = cx.global_mut::<crate::state::SharedAppStore>();
        let Some(entry) = store.host_connections.get_mut("localhost") else {
            return;
        };
        let multibot_core::DaemonTarget::LocalBinary { binary, .. } = &entry.target else {
            return;
        };
        let target = multibot_core::DaemonTarget::local(binary.clone(), &self.settings);
        if entry.manually_disconnected {
            entry.target = target;
            store.refresh_connection_summary();
        } else {
            // Also covers a pending retry, whose timer still holds the old folder.
            self.connect_to_target("localhost".into(), target, cx);
        }
    }

    pub(crate) fn disconnect_host(&mut self, cx: &mut Context<Self>) {
        if !self.connection.host_statuses.is_empty() {
            let host = self.active_session_host().to_string();
            Self::disconnect_host_on_app(&host, cx);
            self.sync_from_shared_store(cx);
            return;
        }
        if cx.has_global::<crate::state::SharedAppStore>() {
            let store = cx.global_mut::<crate::state::SharedAppStore>();
            store.connection_gen = store.connection_gen.wrapping_add(1);
            store.connection_shutdown_tx = None;
            store.connected_target = None;
            store.connected_host = None;
            store.daemon_tx = None;
            store.daemon_version = None;
            store.daemon_binary_hash = None;
            store.sessions.clear();
            store.connection_status = "Disconnected".into();
            store.bump_revision();
            self.sync_from_shared_store(cx);
        } else {
            self.connection.daemon_tx = None;
            self.connection.connected_host = None;
            self.connection.connection_status = "Disconnected".into();
        }
        cx.notify();
    }

    pub(crate) fn render_settings_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut discovered_col = v_flex().gap_2();

        if self.gpu_report.discovered.is_empty() {
            discovered_col =
                discovered_col.child(div().text_xs().text_color(theme::text_muted()).child(
                    "Windows DXGI GPU list appears here automatically when running on Windows.",
                ));
        } else {
            for (idx, gpu) in self.gpu_report.discovered.iter().enumerate() {
                let luid = gpu.luid.clone();
                let is_selected = matches!(
                    &self.settings.gpu,
                    GpuPreference::SpecificLuid { luid: saved } if saved.eq_ignore_ascii_case(&luid)
                );
                let tag = if gpu.is_nvidia() {
                    "NVIDIA — blocked by default"
                } else if gpu.is_software {
                    "WARP Software Fallback"
                } else {
                    "Integrated / Non-NVIDIA"
                };
                let label = format!(
                    "{} · {} · {} MB VRAM · LUID {} [{}]",
                    gpu.name,
                    gpu.vendor_label(),
                    gpu.dedicated_vram_mb,
                    gpu.luid,
                    tag
                );
                let btn = Button::new(SharedString::from(format!("pick-gpu-{idx}")))
                    .small()
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_gpu_preference(
                            GpuPreference::SpecificLuid { luid: luid.clone() },
                            cx,
                        );
                    }));
                discovered_col = discovered_col.child(btn.selected(is_selected));
            }
        }

        let mut content = v_flex().gap_5().w_full();
        match self.settings_tab {
            SettingsTab::Account => {
                let account = &cx.global::<crate::state::SharedAppStore>().account;
                let mut card = v_flex()
                    .gap_3()
                    .p_4()
                    .rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(div().text_sm().child("Multibot Account"))
                    .child(
                        div()
                            .id("account-status")
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(account.status.clone()),
                    )
                    .child(
                        div()
                            .id("account-sidebar-status")
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(account.sidebar_status.clone()),
                    );
                if let Some(email) = &account.email {
                    card = card
                        .child(
                            div()
                                .id("account-email")
                                .test_support()
                                .text_sm()
                                .child(format!("Signed in as {email}")),
                        )
                        .child(
                            Button::new("account-sync")
                                .label("Sync Now")
                                .disabled(account.busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_account_job(crate::account::AccountJob::Sync, cx);
                                })),
                        )
                        .child(
                            Button::new("account-sign-out")
                                .label("Sign out")
                                .disabled(account.busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.voice.cancel();
                                    this.start_account_job(crate::account::AccountJob::SignOut, cx);
                                })),
                        );
                } else {
                    card = card.child(
                        Button::new("account-sign-in")
                            .label("Sign in to Multibot Account")
                            .disabled(account.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_account_job(crate::account::AccountJob::SignIn, cx);
                            })),
                    );
                }
                content = content.child(card);
            }
            SettingsTab::Voice => {
                let provider = self.settings.voice.provider;
                let account = &cx.global::<crate::state::SharedAppStore>().account;
                let (deepgram_key, cohere_key) =
                    (account.deepgram_key.clone(), account.cohere_key.clone());
                let draft = multibot_core::voice::VoiceSettings {
                    provider,
                    api_key: self.inputs.deepgram_key_input.read(cx).value().to_string(),
                    cohere_api_key: self.inputs.cohere_key_input.read(cx).value().to_string(),
                    language: self
                        .inputs
                        .deepgram_language_input
                        .read(cx)
                        .value()
                        .to_string(),
                    speed: self.settings.voice.speed,
                    turn_pace: self.settings.voice.turn_pace,
                    agent_model: self.settings.voice.agent_model,
                };
                let (_, source) = draft.resolved_with_accounts(
                    deepgram_key.as_deref(),
                    cohere_key.as_deref(),
                );
                let source_hint = source.map_or(
                    match provider {
                        VoiceProvider::Deepgram => {
                            "No API key detected. Enter an override or set DEEPGRAM_API_KEY."
                        }
                        VoiceProvider::Cohere => {
                            "No Cohere API key detected. Enter one above or set COHERE_API_KEY."
                        }
                    },
                    |source| source.hint_for(provider),
                );
                let provider_row = h_flex()
                    .gap_2()
                    .child(
                        Button::new("voice-provider-deepgram")
                            .label(VoiceProvider::Deepgram.label())
                            .selected(provider == VoiceProvider::Deepgram)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_voice_provider(VoiceProvider::Deepgram, cx)
                            })),
                    )
                    .child(
                        Button::new("voice-provider-cohere")
                            .label(VoiceProvider::Cohere.label())
                            .selected(provider == VoiceProvider::Cohere)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_voice_provider(VoiceProvider::Cohere, cx)
                            })),
                    );
                let mut card = v_flex()
                    .gap_3()
                    .p_4()
                    .rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(div().text_sm().child("Voice dictation"))
                    .child(provider_row);
                match provider {
                    VoiceProvider::Deepgram => {
                        card = card
                            .child(div().text_xs().text_color(theme::text_muted()).child(
                                "Dictation sends audio to Deepgram. Ctrl+D or Ctrl+Shift+Space toggles the mic; Esc cancels.",
                            ))
                            .child(div().text_xs().child("API key override (optional, stored only in Multibot)"))
                            .child(
                                Input::new(&self.inputs.deepgram_key_input)
                                    .mask_toggle()
                                    .id("deepgram-api-key"),
                            )
                            .child(
                                div()
                                    .id("deepgram-key-source")
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(source_hint),
                            )
                            .child(div().text_xs().child(
                                "Language code: multi (English + German), en, de",
                            ))
                            .child(
                                Input::new(&self.inputs.deepgram_language_input)
                                    .id("deepgram-language"),
                            )
                            .child(div().text_xs().text_color(theme::text_secondary()).child(
                                "Sign in under Account to sync your Deepgram key. Saving a new override also updates your account.",
                            ));
                    }
                    VoiceProvider::Cohere => {
                        card = card
                            .child(div().text_xs().text_color(theme::text_muted()).child(
                                "Dictation sends WAV audio to Cohere Transcribe 2 (cohere-transcribe-2.0). Trial keys allow 20 req/min and 1,000/month. Ctrl+D or Ctrl+Shift+Space toggles the mic; Esc cancels.",
                            ))
                            .child(div().text_xs().child("API key override (optional, stored only in Multibot)"))
                            .child(
                                Input::new(&self.inputs.cohere_key_input)
                                    .mask_toggle()
                                    .id("cohere-api-key"),
                            )
                            .child(
                                div()
                                    .id("cohere-key-source")
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(source_hint),
                            )
                            .child(div().text_xs().child(
                                "Language code: multi or auto (auto-detect), en, de, fr, es, ...",
                            ))
                            .child(
                                Input::new(&self.inputs.deepgram_language_input)
                                    .id("deepgram-language"),
                            )
                            .child(div().text_xs().text_color(theme::text_muted()).child(
                                "Sign in under Account to sync your voice keys once enabled on your account server.",
                            ));
                    }
                }
                card = card.child(
                    Button::new("save-deepgram-settings")
                        .label("Save dictation settings")
                        .disabled(cx.global::<crate::state::SharedAppStore>().account.busy)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.save_dictation_settings(cx)),
                        ),
                );
                content = content.child(card);
            }
            SettingsTab::General => {
                content = content.child(v_flex().gap_3().p_4().rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface()).border_1().border_color(theme::border_subtle())
                    .child(div().text_sm().child("Input box"))
                    .child(div().id("composer-send-help").test_support().text_xs().text_color(theme::text_muted()).child("Enter sends a message. Shift+Enter adds a new line. Ctrl+Enter force sends."))
                    .child(div().text_sm().child("Queued messages"))
                    .child(div().text_xs().text_color(theme::text_secondary())
                        .child("Messages queue while the agent works. Use Send now beside a queued message to interrupt and send it immediately. Offline messages wait for reconnecting.")))
                    .child(h_flex().justify_between().items_center().gap_4().p_4().rounded(RADIUS_BUBBLE)
                        .bg(theme::bg_surface()).border_1().border_color(theme::border_subtle())
                        .child(v_flex().flex_1().min_w_0().gap_1()
                            .child(div().text_sm().child("Keep running in tray"))
                            .child(div().text_xs().text_color(theme::text_secondary())
                                .child("Closing the last window hides Multibot to the Windows system tray so local agents and laptop links stay running.")))
                        .child(Switch::new("keep-running-in-tray")
                            .accessibility_label("Keep running in tray")
                            .checked(self.settings.keep_running_in_tray)
                            .on_click(cx.listener(|this, keep: &bool, _, cx| this.set_keep_running_in_tray(*keep, cx)))))
                    .child(h_flex().justify_between().items_center().gap_4().p_4().rounded(RADIUS_BUBBLE)
                        .bg(theme::bg_surface()).border_1().border_color(theme::border_subtle())
                        .child(v_flex().flex_1().min_w_0().gap_1()
                            .child(div().text_sm().child("Fold old background updates"))
                            .child(div().text_xs().text_color(theme::text_secondary())
                                .child("Short replies to workers, loops and other chats shrink to one line once a newer reply arrives. Click a line to open it.")))
                        .child(Switch::new("fold-old-background-updates")
                            .accessibility_label("Fold old background updates")
                            .checked(self.settings.fold_old_background_updates)
                            .on_click(cx.listener(|this, fold: &bool, _, cx| this.set_fold_old_background_updates(*fold, cx)))))
                    .child(h_flex().justify_between().items_center().gap_4().p_4().rounded(RADIUS_BUBBLE)
                        .bg(theme::bg_surface()).border_1().border_color(theme::border_subtle())
                        .child(v_flex().flex_1().min_w_0().gap_1()
                            .child(div().text_sm().child("Show sidebar groups"))
                            .child(div().text_xs().text_color(theme::text_secondary())
                                .child("Turn off to show every workspace as a single flat list without group headers. Saved groups return if you turn this back on.")))
                        .child(Switch::new("show-sidebar-groups")
                            .accessibility_label("Show sidebar groups")
                            .checked(self.settings.show_sidebar_groups)
                            .on_click(cx.listener(|this, show: &bool, _, cx| this.set_show_sidebar_groups(*show, cx)))))
                    .child(self.render_smart_sections_card(cx));
            }
            SettingsTab::Hosts => {
                let local_active = self
                    .connection
                    .host_statuses
                    .iter()
                    .find(|s| s.host_label == "localhost")
                    .is_some_and(|s| s.connected || s.status.starts_with("Connecting to "));
                let local_button = if local_active {
                    Button::new("disconnect-local")
                        .small()
                        .label("Disconnect")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_local_host_enabled(false, cx)
                        }))
                } else {
                    Button::new("connect-local")
                        .small()
                        .label("Connect")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_local_host_enabled(true, cx)
                        }))
                };
                let mut hosts = v_flex().gap_3().p_4().rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface()).border_1().border_color(theme::border_subtle())
                    .child(div().text_xs().text_color(theme::text_secondary()).child(self.connection.connection_status.clone()))
                    .child(h_flex().justify_between().items_center().gap_2().child("Local")
                        .child(local_button))
                    .child(v_flex().gap_1()
                        .child(div().text_xs().text_color(theme::text_secondary()).child("Local projects folder"))
                        .child(h_flex().gap_2()
                            .child(div().flex_1().min_w_0().child(Input::new(&self.inputs.local_projects_dir_input).id("local-projects-dir")))
                            .child(Button::new("save-local-projects-dir").label("Save")
                                .on_click(cx.listener(|this, _, window, cx| this.save_local_projects_dir(window, cx))))));
                if self.settings.ssh_hosts.len() > 1 || self.connection.host_statuses.len() > 1 {
                    hosts = hosts.child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("reconnect-all-hosts")
                                    .small()
                                    .label("Reconnect all")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.reconnect_all_hosts(cx)),
                                    ),
                            )
                            .child(
                                Button::new("disconnect-all-hosts")
                                    .small()
                                    .label("Disconnect all")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        Self::disconnect_all_hosts(cx);
                                        this.sync_from_shared_store(cx);
                                    })),
                            ),
                    );
                }
                for (idx, host) in self.settings.ssh_hosts.iter().enumerate() {
                    let host = host.clone();
                    let snapshot = self
                        .connection
                        .host_statuses
                        .iter()
                        .find(|s| s.host_label == host.name);
                    let active = snapshot
                        .is_some_and(|s| s.connected || s.status.starts_with("Connecting to "));
                    let status = snapshot
                        .map(|s| {
                            if s.connected {
                                format!(
                                    "Connected · v{} · {} sessions",
                                    s.daemon_version.as_deref().unwrap_or("?"),
                                    s.session_count
                                )
                            } else {
                                s.status.clone()
                            }
                        })
                        .unwrap_or_else(|| "Offline".into());
                    hosts = hosts.child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                v_flex().gap_1().child(host.name.clone()).child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child(format!("{} · {status}", host.ssh_target())),
                                ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("host-{idx}")))
                                    .small()
                                    .label(if active { "Disconnect" } else { "Connect" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if active {
                                            Self::disconnect_host_on_app(&host.name, cx);
                                            this.sync_from_shared_store(cx);
                                        } else {
                                            this.connect_to_target(
                                                host.name.clone(),
                                                multibot_core::DaemonTarget::RemoteSsh {
                                                    host: host.clone(),
                                                    bundled_linux_binary:
                                                        Self::find_bundled_linux_daemon(),
                                                },
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    );
                }
                if self.connection.connected_host.is_some() {
                    hosts = hosts.child(
                        Button::new("disconnect-host")
                            .small()
                            .label("Disconnect host")
                            .on_click(cx.listener(|this, _, _, cx| this.disconnect_host(cx))),
                    );
                }
                content = content.child(hosts).child(v_flex().gap_3().p_4().rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface()).border_1().border_color(theme::border_subtle())
                    .child(div().text_sm().child("Add a host"))
                    .child(h_flex().gap_2().child(div().flex_1().min_w_0().child(Input::new(&self.inputs.host_input).id("host-input")))
                        .child(Button::new("add-host").label("Add Host").on_click(cx.listener(|this, _, window, cx| this.add_ssh_host_from_input(window, cx))))));
            }
            // Rendered by `render_settings_workspaces` in place of the shared scroller.
            SettingsTab::Workspaces => {}
            SettingsTab::Usage => content = content.child(self.render_usage_limits(cx)),
            SettingsTab::Gpu => {
                let (gpu, _) = self.active_gpu_summary();
                content =
                    content.child(
                        v_flex()
                            .gap_3()
                            .p_4()
                            .rounded(RADIUS_BUBBLE)
                            .bg(theme::bg_surface())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme::accent_green())
                                    .child(format!("Active GPU: {gpu}")),
                            )
                            .child(div().text_xs().text_color(theme::text_secondary()).child(
                                format!(
                                    "{} · {}",
                                    self.footprint_label, self.connection.connection_status
                                ),
                            ))
                            .child(
                                Button::new("gpu-mode-auto")
                                    .label("Auto (iGPU, 0% NVIDIA)")
                                    .selected(self.settings.gpu == GpuPreference::AutoIntegrated)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_gpu_preference(GpuPreference::AutoIntegrated, cx)
                                    })),
                            )
                            .child(
                                Button::new("gpu-mode-software")
                                    .label("Software Only (WARP)")
                                    .selected(self.settings.gpu == GpuPreference::SoftwareOnly)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_gpu_preference(GpuPreference::SoftwareOnly, cx)
                                    })),
                            )
                            .child(discovered_col)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child("Restart Multibot after changing the adapter."),
                            ),
                    );
            }
            SettingsTab::Shortcuts => {
                let mut index = 0;
                for category in multibot_keys::ALL_CATEGORIES {
                    let mut card = v_flex()
                        .gap_2()
                        .p_4()
                        .rounded(RADIUS_BUBBLE)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(div().text_sm().child(category.label()));
                    for spec in multibot_keys::by_category(category) {
                        card = card.child(
                            h_flex()
                                .id(SharedString::from(format!("settings-shortcut-{index}")))
                                .test_support()
                                .justify_between()
                                .gap_3()
                                .text_xs()
                                .child(div().flex_1().child(spec.description))
                                .child(div().text_color(theme::text_muted()).child(spec.display)),
                        );
                        index += 1;
                    }
                    content = content.child(card);
                }
            }
            SettingsTab::Updates => {
                content = content
                    .child(
                        v_flex()
                            .gap_3()
                            .p_4()
                            .rounded(RADIUS_BUBBLE)
                            .bg(theme::bg_surface())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .child(
                                div()
                                    .id("settings-version-label")
                                    .test_support()
                                    .text_sm()
                                    .child(format!(
                                        "Multibot v{}",
                                        multibot_proto::build_version()
                                    )),
                            )
                            .child(
                                Button::new("settings-check-updates-btn")
                                    .label("Check for Updates")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.trigger_update_check(cx)),
                                    ),
                            ),
                    )
                    .when_some(self.render_update_card(true, cx), |el, card| el.child(card));
            }
        }
        let mut rail = v_flex()
            .id("settings-nav")
            .test_support()
            .w(px(216.0))
            .flex_shrink_0()
            .h_full()
            .p_3()
            .gap_1()
            .bg(theme::bg_sidebar())
            // Same leading inset as the tab labels below (Medium button `px_2p5`),
            // so the title and every nav label start on one vertical line.
            .child(
                div()
                    .id("settings-nav-title")
                    .px_2p5()
                    .py_2()
                    .text_sm()
                    .child(
                        div()
                            .id("settings-nav-title-text")
                            .test_support()
                            .child("Settings"),
                    ),
            );
        for tab in SettingsTab::ALL {
            rail = rail.child(
                Button::new(tab.id())
                    .w_full()
                    .ghost()
                    .label(tab.title())
                    .child(div().flex_1())
                    .selected(self.settings_tab == tab)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings_tab = tab;
                        this.request_visible_usage_limits(cx);
                        window.focus(&this.focus.settings_focus_handle, cx);
                        cx.notify();
                    })),
            );
        }
        div()
            .id("settings-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.58))
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.set_main_surface(crate::state::MainSurface::Chat);
                this.focus_active_surface_default(window, cx);
                cx.notify();
            }))
            .child(
                h_flex()
                    .id("settings-console")
                    .test_support()
                    .w(px(980.0))
                    .max_w_full()
                    .h_full()
                    .max_h(px(760.0))
                    .rounded(crate::theme::RADIUS_MODAL)
                    .overflow_hidden()
                    .bg(theme::bg_canvas())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .occlude()
                    .focus_trap("settings-console", &self.focus.settings_focus_handle)
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .on_mouse_up(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                        if this.handle_settings_workspaces_key(ev, window, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .child(rail)
                    .child(
                        v_flex()
                            .id("settings-content")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(
                                v_flex()
                                    .p_5()
                                    .gap_2()
                                    // The close button shares the heading's row so
                                    // `items_center()` puts its centre on the
                                    // heading's centre line.
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .id("settings-pane-title")
                                                    .test_support()
                                                    .text_lg()
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                                    .text_color(theme::text_primary())
                                                    .child(match self.settings_tab {
                                                        SettingsTab::Usage => {
                                                            "Subscription usage limits"
                                                        }
                                                        tab => tab.title(),
                                                    }),
                                            )
                                            .child(
                                                Button::new("settings-close")
                                                    .xsmall()
                                                    .icon(lucide_icon(icons::X, 12.0))
                                                    .accessibility_label("Close settings")
                                                    .tooltip(crate::icons::shortcut_tooltip(
                                                        "Close",
                                                        "system.escape",
                                                    ))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.set_main_surface(
                                                                crate::state::MainSurface::Chat,
                                                            );
                                                            this.focus_active_surface_default(
                                                                window, cx,
                                                            );
                                                            cx.notify();
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .id("settings-pane-subtitle")
                                                    .test_support()
                                                    .text_xs()
                                                    .text_color(theme::text_secondary())
                                                    .child(self.settings_tab.subtitle()),
                                            )
                                            .when(
                                                self.settings_tab == SettingsTab::Workspaces,
                                                |el| {
                                                    el.child(
                                                        self.render_settings_new_workspace_button(
                                                            cx,
                                                        ),
                                                    )
                                                },
                                            ),
                                    ),
                            )
                            .child(if self.settings_tab == SettingsTab::Workspaces {
                                // Order list and inspector scroll on their own, so the
                                // shared scroller would give them unbounded height.
                                self.render_settings_workspaces(cx).into_any_element()
                            } else {
                                div()
                                    .id("settings-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_5()
                                    .pt_0()
                                    .child(content)
                                    .when_some(self.notice.clone(), |el, note| {
                                        el.child(div().pt_4().text_xs().child(note))
                                    })
                                    .into_any_element()
                            }),
                    ),
            )
    }

    fn select_voice_provider(&mut self, provider: VoiceProvider, cx: &mut Context<Self>) {
        if self.settings.voice.provider == provider {
            return;
        }
        self.settings.voice.provider = provider;
        self.voice.cancel();
        self.notice = Some(format!("Dictation provider set to {}.", provider.label()));
        self.save_general_preferences(cx);
    }

    fn save_dictation_settings(&mut self, cx: &mut Context<Self>) {
        let provider = self.settings.voice.provider;
        let config = multibot_core::voice::VoiceSettings {
            provider,
            api_key: multibot_core::voice::normalize_api_key(
                self.inputs.deepgram_key_input.read(cx).value().as_str(),
            ),
            cohere_api_key: multibot_core::voice::normalize_cohere_api_key(
                self.inputs.cohere_key_input.read(cx).value().as_str(),
            ),
            language: self
                .inputs
                .deepgram_language_input
                .read(cx)
                .value()
                .trim()
                .to_owned(),
            speed: self.settings.voice.speed,
            turn_pace: self.settings.voice.turn_pace,
            agent_model: self.settings.voice.agent_model,
        };
        let active_key = match provider {
            VoiceProvider::Deepgram => &config.api_key,
            VoiceProvider::Cohere => &config.cohere_api_key,
        };
        let validation = if active_key.is_empty() {
            if provider == VoiceProvider::Cohere {
                config.cohere_language().map(|_| ())
            } else {
                Ok(())
            }
        } else {
            config.validate()
        };
        if let Err(err) = validation {
            self.notice = Some(err.to_string());
            cx.notify();
            return;
        }
        let deepgram_changed = config.api_key != self.settings.voice.api_key;
        let cohere_changed = config.cohere_api_key != self.settings.voice.cohere_api_key;
        {
            let store = cx.global_mut::<crate::state::SharedAppStore>();
            if deepgram_changed && !config.api_key.is_empty() {
                store.account.deepgram_key = None;
            }
            if cohere_changed && !config.cohere_api_key.is_empty() {
                store.account.cohere_key = None;
            }
        }
        self.voice.cancel();
        self.settings.voice = config;
        self.notice = Some("Dictation settings saved.".into());
        self.save_general_preferences(cx);
        let upload_keys = (deepgram_changed && !self.settings.voice.api_key.is_empty())
            || (cohere_changed && !self.settings.voice.cohere_api_key.is_empty());
        if upload_keys && cx.global::<crate::state::SharedAppStore>().account.email.is_some() {
            self.start_account_job(crate::account::AccountJob::UploadKey, cx);
        }
    }

    fn save_general_preferences(&mut self, cx: &mut Context<Self>) {
        self.sync_settings_to_shared(cx);
        if self.is_disk_persistence_enabled(cx)
            && let Err(err) = self.settings.save()
        {
            self.notice = Some(format!("Could not save preferences: {err}"));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, TestAppContext};

    /// A GPUI Kit `Medium` button (the size the nav tabs use) insets its label
    /// by `px_2p5`, so its label starts this far inside the button's left edge.
    const NAV_LABEL_INSET: f32 = 10.0;

    /// MBRU-115: the nav title starts on the same vertical line as every tab
    /// label, and the close button centres on the pane heading.
    #[gpui_kit::test]
    fn settings_nav_title_and_close_button_sit_on_their_gridlines(cx: &mut TestAppContext) {
        let (handle, _view) = crate::app::tests::open_test_view_with_entity(cx);
        cx.update_window(handle, |_, window, cx| {
            window.press("ctrl-,", cx);
            window.render_frame(cx);

            let title_left = window
                .find("settings-nav-title-text")
                .bounds()
                .left()
                .as_f32();
            for tab in SettingsTab::ALL {
                let label_left = window.find(tab.id()).bounds().left().as_f32() + NAV_LABEL_INSET;
                assert!(
                    (label_left - title_left).abs() <= 0.5,
                    "{} starts at x={label_left} but Settings starts at x={title_left}",
                    tab.title()
                );
            }

            let heading = window.find("settings-pane-title").bounds();
            let close = window.find("settings-close").bounds();
            assert!(
                (close.center().y.as_f32() - heading.center().y.as_f32()).abs() <= 1.0,
                "close button centre y={} but the heading centre y={}",
                close.center().y.as_f32(),
                heading.center().y.as_f32()
            );

            let console_right = window.find("settings-console").bounds().right().as_f32();
            assert!(
                (console_right - close.right().as_f32() - 20.0).abs() <= 1.0,
                "close button right edge x={} is not flush with the card inset x={}",
                close.right().as_f32(),
                console_right - 20.0
            );
        })
        .unwrap();
    }
}
