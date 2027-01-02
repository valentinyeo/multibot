use super::*;
use crate::provider_switch::ResolvedCliVersion;
use gpui_kit::base::TestTextExt;
use multibot_proto::{
    HarnessChoice, ModelChoice, model_family, strip_antigravity_effort_suffix, upgrade_model_id,
};

fn composer_models(agent: AgentKind) -> &'static [(&'static str, &'static str)] {
    match agent {
        AgentKind::Claude => &[
            ("Opus", "opus"),
            ("Sonnet", "sonnet"),
            ("Fable", "fable"),
            ("Haiku", "haiku"),
        ],
        AgentKind::Codex => &[
            ("GPT-6.1 Sol", "gpt-6.1-sol"),
            ("GPT-5.4", "gpt-5.4"),
            ("Codex", "gpt-5.3-codex"),
        ],
        AgentKind::Antigravity => &[
            ("Gemini 4 Neon", "gemini-4-neon"),
            ("Gemini 4 Carbon", "gemini-4-carbon"),
            ("Gemini Helium", "gemini-helium"),
            ("Gemini 4 Hydrogen", "gemini-4-hydrogen"),
            ("Orchestrator", "gemini-pro-orchestrator-neon"),
        ],
        AgentKind::Shell | AgentKind::Pi | AgentKind::Cursor => &[],
    }
}

/// One chip in the composer's model list, with the host's own default carried through so it
/// can be highlighted instead of guessed from list order.
struct ResolvedComposerModel {
    label: String,
    id: String,
    is_default: bool,
}

/// The chips to offer for one harness: the host's live catalog when it reported one, else the
/// built-in aliases plus whatever Pi providers the host listed.
fn resolved_composer_models(
    agent: AgentKind,
    server_models: &[ModelChoice],
    provider_choices: &[HarnessChoice],
) -> Vec<ResolvedComposerModel> {
    if !server_models.is_empty() {
        return server_models
            .iter()
            .map(|model| ResolvedComposerModel {
                label: model.label.clone(),
                id: model.id.clone(),
                is_default: model.is_default,
            })
            .collect();
    }
    let mut models: Vec<ResolvedComposerModel> = composer_models(agent)
        .iter()
        .map(|(label, id)| ResolvedComposerModel {
            label: (*label).to_string(),
            id: (*id).to_string(),
            is_default: false,
        })
        .collect();
    if agent == AgentKind::Pi {
        for choice in provider_choices {
            if choice.agent == AgentKind::Pi
                && let Some(model) = choice.model.as_ref()
                && !models.iter().any(|entry| entry.id == *model)
            {
                models.push(ResolvedComposerModel {
                    label: choice.label.clone(),
                    id: model.clone(),
                    is_default: false,
                });
            }
        }
    }
    models
}

/// The newest offered release of `model`, or `model` itself when nothing offered is newer.
fn newest_composer_model<'a>(
    agent: AgentKind,
    model: &'a str,
    available: &'a [ResolvedComposerModel],
) -> &'a str {
    upgrade_model_id(
        agent,
        model,
        available.iter().map(|entry| entry.id.as_str()),
    )
}

fn effective_composer_model<'a>(
    agent: AgentKind,
    session: Option<&'a SessionSummary>,
    options: &'a SessionOptions,
    available: &'a [ResolvedComposerModel],
) -> &'a str {
    if let Some(model) = options.model.as_deref() {
        return newest_composer_model(agent, model, available);
    }
    if let Some(raw) = session.and_then(|s| s.model.as_deref()) {
        // An exact id the host offers wins, so `gpt-6.2-sol` never resolves to `gpt-6.1-sol`. A
        // release the host does not list yet keeps its own name instead of a bare alias.
        let newest = newest_composer_model(agent, raw, available);
        let family = model_family(agent, raw);
        if available.iter().any(|entry| {
            entry.id == newest || (family.is_some() && model_family(agent, &entry.id) == family)
        }) {
            return newest;
        }
        let lower = raw.to_ascii_lowercase();
        return composer_models(agent)
            .iter()
            .find(|(_, id)| match agent {
                AgentKind::Claude | AgentKind::Codex => lower.contains(id),
                AgentKind::Antigravity => {
                    lower.starts_with(id.strip_suffix("-medium").unwrap_or(id))
                }
                _ => false,
            })
            .map_or(raw, |(_, id)| *id);
    }
    // The model the host itself is configured to run beats list order.
    if let Some(entry) = available.iter().find(|entry| entry.is_default) {
        return entry.id.as_str();
    }
    available
        .first()
        .map(|entry| entry.id.as_str())
        .or_else(|| composer_models(agent).first().map(|(_, id)| *id))
        .unwrap_or("System default")
}

fn effective_composer_effort(
    agent: AgentKind,
    session: Option<&SessionSummary>,
    options: &SessionOptions,
    available: &[ResolvedComposerModel],
) -> EffortLevel {
    if let Some(effort) = options.effort.or_else(|| session.and_then(|s| s.effort)) {
        return effort;
    }
    if agent == AgentKind::Antigravity {
        let own_effort = |model: &str| strip_antigravity_effort_suffix(model).1;
        if let Some(effort) = options.model.as_deref().and_then(own_effort).or_else(|| {
            session
                .and_then(|s| s.model.as_deref())
                .and_then(own_effort)
        }) {
            return effort;
        }
        // Keep these defaults aligned with multibotd's resolve_antigravity_model.
        let model = effective_composer_model(agent, session, options, available);
        if model == "claude-opus-5-5"
            || matches!(
                model_family(agent, model),
                Some("neon" | "helium" | "hydrogen")
            )
        {
            return EffortLevel::High;
        }
    }
    EffortLevel::Medium
}

fn composer_model_label(agent: AgentKind, model: &str) -> String {
    composer_models(agent)
        .iter()
        .find(|(_, id)| *id == model)
        .map_or_else(
            || model.replace(['-', '_'], " "),
            |(label, _)| label.to_string(),
        )
}

/// The name of the model a picked `model` runs as: the host's own label, else the built-in one.
fn picked_model_label(
    agent: AgentKind,
    model: &str,
    available: &[ResolvedComposerModel],
) -> String {
    let newest = newest_composer_model(agent, model, available);
    available
        .iter()
        .find(|entry| entry.id == newest)
        .map_or_else(
            || composer_model_label(agent, newest),
            |entry| entry.label.clone(),
        )
}

/// The installed CLI version, amber when a newer one is available.
fn render_cli_version(id: String, version: &ResolvedCliVersion) -> AnyElement {
    let color = if version.update_available.is_some() {
        theme::accent_amber()
    } else {
        theme::text_muted()
    };
    div()
        .id(SharedString::from(id))
        .test_support()
        .flex_shrink_0()
        .text_xs()
        .child(Label::new(version.label()).text_color(color))
        .into_any_element()
}

const REMOVE_QUEUED_LABEL: &str = "Remove queued message";

/// One muted 24px icon action at the end of a queued message row.
fn queued_row_action(
    id: String,
    icon: &'static [u8],
    label: &'static str,
    tooltip: SharedString,
) -> Button {
    Button::new(id)
        .ghost()
        .size(px(24.0))
        .rounded(RADIUS_CHIP)
        .icon(lucide_icon(icon, 14.0))
        .accessibility_label(label)
        .tooltip(tooltip)
}

/// The single queued message row layout: the preview fills the row and the actions sit right.
fn render_queued_row(
    row_id: String,
    display: &QueuedMessageDisplay,
    body_id_prefix: &str,
    focused: bool,
    actions: Vec<Button>,
) -> AnyElement {
    h_flex()
        .id(SharedString::from(row_id))
        .test_support()
        .relative()
        // Drawn behind the row and outside its box, so selecting a row never moves the tray.
        .when(focused, |el| {
            el.child(
                div()
                    .id("queue-row-focus")
                    .test_support()
                    .absolute()
                    .top(px(-4.0))
                    .bottom(px(-4.0))
                    .left(px(-8.0))
                    .right(px(-8.0))
                    .rounded(RADIUS_ROW)
                    .bg(theme::bg_active_row())
                    .border_1()
                    .border_color(theme::accent_blue()),
            )
        })
        .gap_2p5()
        .items_start()
        .text_xs()
        .child(render_queued_message_body(display, body_id_prefix))
        .child(
            h_flex()
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .children(actions),
        )
        .into_any_element()
}

fn render_queued_message_body(display: &QueuedMessageDisplay, row_id_prefix: &str) -> AnyElement {
    let body = div()
        .id(SharedString::from(format!("{row_id_prefix}-body")))
        .test_support()
        .min_w_0()
        .truncate()
        .text_xs()
        .text_color(theme::text_primary())
        .child(Label::new(display.body.clone()).text_color(theme::text_primary()));
    let Some(quote_preview) = &display.quote else {
        return body.flex_1().pt(px(3.0)).into_any_element();
    };
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(
            h_flex()
                .id(SharedString::from(format!("{row_id_prefix}-quote")))
                .test_support()
                .items_center()
                .gap_1p5()
                .px_2()
                .py_0p5()
                .rounded(px(6.0))
                .bg(theme::bg_canvas())
                .min_w_0()
                .max_w_full()
                .child(
                    div()
                        .w(px(2.0))
                        .h(px(12.0))
                        .rounded(RADIUS_CHIP)
                        .bg(theme::accent_blue())
                        .flex_shrink_0(),
                )
                .child(lucide_icon(icons::CORNER_DOWN_LEFT, 12.0).text_color(theme::text_muted()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(Label::new(quote_preview.clone()).text_color(theme::text_muted())),
                ),
        )
        .child(body)
        .into_any_element()
}

impl MultibotView {
    /// The harness the composer talks to: the open room's, the open session's, else the draft's.
    pub(crate) fn active_composer_agent(&self) -> AgentKind {
        if self.rooms.open.is_some() {
            return self
                .rooms
                .harness
                .as_ref()
                .map_or(AgentKind::Claude, |h| h.agent);
        }
        self.selection
            .selected_session
            .as_ref()
            .map(|s| s.agent)
            .or_else(|| self.chat_state.draft_session.as_ref().map(|d| d.agent))
            .unwrap_or(AgentKind::Claude)
    }

    /// Switches the draft's harness and loads that harness's slash commands.
    pub(crate) fn set_draft_agent(
        &mut self,
        agent: AgentKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = &mut self.chat_state.draft_session else {
            return;
        };
        let changed = draft.agent != agent;
        draft.agent = agent;
        draft.open_picker = None;
        if changed {
            self.chat_state.draft_options = SessionOptions::default();
            self.request_draft_commands();
            if self.slash_picker_state.is_open() {
                self.sync_slash_picker_from_composer(cx);
            }
        }
        self.inputs
            .prompt_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn composer_full_access_disabled(&self) -> bool {
        let session = self.selection.selected_session.as_ref();
        self.active_composer_agent() == AgentKind::Claude
            && (session.is_some_and(|s| s.full_access_disabled)
                || self.session_inputs().iter().any(|input| {
                    input.host == self.active_session_host()
                        && input.summary.agent == AgentKind::Claude
                        && input.summary.full_access_disabled
                }))
    }

    pub(crate) fn composer_effective_permission(&self) -> Option<PermissionLevel> {
        let requested = self
            .active_composer_options()
            .permission
            .filter(|p| *p != PermissionLevel::FullAccess);
        if self.composer_full_access_disabled() && requested.is_none() {
            return Some(
                self.selection
                    .selected_session
                    .as_ref()
                    .and_then(|s| s.effective_permission)
                    .filter(|p| *p != PermissionLevel::FullAccess)
                    .unwrap_or(PermissionLevel::Auto),
            );
        }
        requested
    }

    pub(crate) fn composer_options_for(&self, session: &SessionSummary) -> Option<SessionOptions> {
        self.chat_state
            .composer_options
            .get(&self.session_key_for(session))
            .filter(|options| !options.is_default())
            .cloned()
    }

    pub(crate) fn spawn_composer_options(&self, agent: AgentKind) -> Option<SessionOptions> {
        let options = match &self.selection.selected_session {
            Some(session) if session.agent == agent => self.composer_options_for(session),
            Some(_) => None,
            None if self
                .chat_state
                .draft_session
                .as_ref()
                .map_or(agent == AgentKind::Claude, |draft| draft.agent == agent) =>
            {
                Some(self.chat_state.draft_options.clone())
            }
            None => None,
        };
        options.and_then(|options| {
            let (options, _) = agent.carry_options_to(&options);
            (!options.is_default()).then_some(options)
        })
    }

    pub(crate) fn active_composer_options(&self) -> SessionOptions {
        self.selection
            .selected_session
            .as_ref()
            .and_then(|s| self.composer_options_for(s))
            .unwrap_or_else(|| {
                if self.selection.selected_session.is_none() {
                    self.chat_state.draft_options.clone()
                } else {
                    SessionOptions::default()
                }
            })
    }

    pub(crate) fn update_composer_options(
        &mut self,
        update: impl FnOnce(&mut SessionOptions),
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = &self.selection.selected_session {
            let key = self.session_key_for(session);
            update(self.chat_state.composer_options.entry(key).or_default());
        } else {
            update(&mut self.chat_state.draft_options);
        }
        cx.notify();
    }

    pub(crate) fn send_selected_session_options(&self) {
        let Some(session) = &self.selection.selected_session else {
            return;
        };
        let Some(tx) = self.active_session_tx() else {
            return;
        };
        let options = self.composer_options_for(session).unwrap_or_default();
        let _ = tx.send(ClientRequest::SetSessionOptions {
            session_id: session.id.clone(),
            agent: session.agent,
            source_path: Some(session.source_path.clone()),
            options,
        });
    }

    pub(super) fn render_composer_options(&self, cx: &mut Context<Self>) -> AnyElement {
        let agent = self.active_composer_agent();
        let options = self.active_composer_options();
        let caps = agent.capabilities();
        let mut menu = v_flex()
            .id("composer-options")
            .test_support()
            .w(px(390.0))
            .p_3()
            .gap_2()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .occlude()
            .shadow_lg()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .child("Provider / Harness"),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("composer-provider")
                            .small()
                            .label(agent.label())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_provider_picker(window, cx)
                            })),
                    )
                    .children(
                        self.active_cli_version(agent).map(|version| {
                            render_cli_version("composer-cli-version".into(), &version)
                        }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .child("AI model"),
            );
        let session = self.selection.selected_session.as_ref();
        let provider_choices = self.provider_choices();
        let mut models =
            resolved_composer_models(agent, &self.provider_models(agent), &provider_choices);
        let active_model = effective_composer_model(agent, session, &options, &models).to_string();
        let active_effort = effective_composer_effort(agent, session, &options, &models);
        if !models
            .iter()
            .any(|entry| entry.id.eq_ignore_ascii_case(&active_model))
        {
            models.push(ResolvedComposerModel {
                label: composer_model_label(agent, &active_model),
                id: active_model.clone(),
                is_default: false,
            });
        }
        // A chip that only mirrors what the host already ran must not invent an override. When
        // the host reported nothing, the click is the only thing that can send `--model`, so
        // even the highlighted chip has to record one.
        let has_reported_model = session.and_then(|s| s.model.as_deref()).is_some();
        let has_reported_effort = session.and_then(|s| s.effort).is_some();
        let mut row = h_flex().flex_wrap().gap_1();
        for (index, model) in models.into_iter().enumerate() {
            let selected = active_model == model.id;
            let explicit_model = options.model.clone();
            row = row.child(
                Button::new(format!("composer-model-{index}"))
                    .small()
                    .label(model.label.clone())
                    .when(selected, |b| b.icon(lucide_icon(icons::CHECK, 14.0)))
                    .selected(selected)
                    .toggled(selected)
                    .when(selected, |b| b.primary())
                    .disabled(!caps.model)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let already_explicit = explicit_model.as_deref() == Some(model.id.as_str());
                        let skip_noop = already_explicit
                            || (selected && explicit_model.is_none() && has_reported_model);
                        if !skip_noop {
                            this.update_composer_options(
                                |o| {
                                    o.model =
                                        (model.id != "System default").then(|| model.id.clone());
                                },
                                cx,
                            );
                            this.send_selected_session_options();
                        }
                    })),
            );
        }
        menu = menu
            .child(
                div()
                    .id("composer-model-list")
                    .test_support()
                    .max_h(px(200.0))
                    .overflow_y_scroll()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(row),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .child("Effort level"),
            );
        let mut row = h_flex().flex_wrap().gap_1();
        for (index, (label, effort)) in [
            ("Low", EffortLevel::Low),
            ("Medium", EffortLevel::Medium),
            ("High", EffortLevel::High),
            (
                if agent == AgentKind::Antigravity {
                    "XHigh"
                } else {
                    "Max"
                },
                EffortLevel::Max,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if effort == EffortLevel::Max && !caps.max_effort {
                continue;
            }
            let selected = active_effort == effort;
            let explicit_effort = options.effort;
            row = row.child(
                Button::new(format!("composer-effort-{index}"))
                    .small()
                    .label(label)
                    .when(selected, |b| b.icon(lucide_icon(icons::CHECK, 14.0)))
                    .selected(selected)
                    .toggled(selected)
                    .when(selected, |b| b.primary())
                    .disabled(!caps.effort)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let already_explicit = explicit_effort == Some(effort);
                        let skip_noop = already_explicit
                            || (selected && explicit_effort.is_none() && has_reported_effort);
                        if !skip_noop {
                            this.update_composer_options(|o| o.effort = Some(effort), cx);
                            this.send_selected_session_options();
                        }
                    })),
            );
        }
        menu = menu.child(row).child(
            div()
                .text_xs()
                .text_color(theme::text_secondary())
                .child("Permission level"),
        );
        let full_access_disabled = self.composer_full_access_disabled();
        let effective_permission = self.composer_effective_permission();
        let mut row = h_flex().flex_wrap().gap_1();
        for (index, (label, permission)) in [
            ("Full access", None),
            ("Ask", Some(PermissionLevel::Ask)),
            ("Auto", Some(PermissionLevel::Auto)),
        ]
        .into_iter()
        .enumerate()
        {
            let selected = effective_permission == permission;
            let disabled = !caps.permission || (full_access_disabled && permission.is_none());
            row = row.child(
                Button::new(format!("composer-permission-{index}"))
                    .small()
                    .label(label)
                    .when(selected, |b| b.icon(lucide_icon(icons::CHECK, 14.0)))
                    .selected(selected)
                    .toggled(selected)
                    .when(selected, |b| b.primary())
                    .disabled(disabled)
                    .when(full_access_disabled && permission.is_none(), |b| {
                        b.tooltip("Full access is disabled on this host (forced to Auto)")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !disabled {
                            this.update_composer_options(|o| o.permission = permission, cx);
                        }
                    })),
            );
        }
        let permission_help = if !caps.permission {
            "This agent uses defaults; overrides are not supported."
        } else if full_access_disabled {
            if effective_permission == Some(PermissionLevel::Ask) {
                "Full access is disabled on this host. Using Ask."
            } else {
                "Full access is disabled on this host. Using Auto."
            }
        } else if options.permission.is_none()
            || options.permission == Some(PermissionLevel::FullAccess)
        {
            "Full access (default) bypasses approval checks."
        } else if agent == AgentKind::Pi {
            "Applies on the next turn. Ask limits Pi to read-only tools; Auto allows file edits, without shell commands."
        } else {
            "Applies on the next turn. Auto allows workspace edits."
        };
        menu.child(row)
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(permission_help)
                    .test_text(permission_help),
            )
            .child(
                Button::new("composer-attach")
                    .small()
                    .label("Attach files…")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.chat_state.composer_menu_open = false;
                        this.prompt_attach_files(window, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn render_draft_session_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let draft = self.chat_state.draft_session.as_ref()?;
        if self.selection.selected_session.is_some() {
            return None;
        }
        let pill = |id, label: String, picker| {
            div()
                .id(id)
                .test_support()
                .role(Role::Button)
                .cursor_pointer()
                .px_3()
                .py_1p5()
                .rounded(RADIUS_CHIP)
                .bg(theme::bg_surface())
                .border_1()
                .border_color(theme::border_subtle())
                .text_sm()
                .child(
                    h_flex()
                        .gap_1()
                        .child(label)
                        .child(lucide_icon(icons::CHEVRON_DOWN, 12.0)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if picker == DraftPicker::Project {
                        this.open_draft_project_palette(window, cx);
                        return;
                    }
                    if let Some(draft) = &mut this.chat_state.draft_session {
                        draft.open_picker = if draft.open_picker == Some(picker) {
                            None
                        } else {
                            Some(picker)
                        };
                    }
                    this.chat_state.composer_menu_open = false;
                    cx.notify();
                }))
        };
        let project = draft
            .cwd
            .as_deref()
            .map(|path| extract_basename(path).to_string())
            .unwrap_or_else(|| "No project".into());
        let project = if self
            .connection
            .host_txs
            .values()
            .filter(|tx| !tx.is_closed())
            .count()
            > 1
        {
            format!("{project} · {}", draft.host)
        } else {
            project
        };
        let mut bar = h_flex()
            .id("draft-session-bar")
            .test_support()
            .relative()
            .gap_2()
            .pb_2()
            .child(pill(
                "draft-harness-pill",
                draft.agent.label().into(),
                DraftPicker::Harness,
            ))
            .child(pill("draft-project-pill", project, DraftPicker::Project));
        if draft.open_picker == Some(DraftPicker::Harness) {
            let mut menu = v_flex()
                .id("draft-harness-menu")
                .test_support()
                .min_w(px(240.0))
                .max_w(px(480.0))
                .max_h(px(240.0))
                .overflow_y_scroll()
                .p_2()
                .gap_1()
                .rounded(RADIUS_ROW)
                .bg(theme::bg_surface())
                .border_1()
                .border_color(theme::border_subtle())
                .shadow_lg()
                .occlude();
            for (i, agent) in [
                AgentKind::Antigravity,
                AgentKind::Codex,
                AgentKind::Claude,
                AgentKind::Shell,
                AgentKind::Pi,
                AgentKind::Cursor,
            ]
            .into_iter()
            .enumerate()
            {
                let selected = draft.agent == agent;
                menu = menu.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(format!("draft-harness-option-{i}"))
                                .small()
                                .flex_1()
                                .label(agent.label())
                                .selected(selected)
                                .toggled(selected)
                                .when(selected, |button| {
                                    button.icon(lucide_icon(icons::CHECK, 14.0))
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_draft_agent(agent, window, cx);
                                })),
                        )
                        .children(self.active_cli_version(agent).map(|version| {
                            render_cli_version(format!("draft-harness-version-{i}"), &version)
                        })),
                );
            }
            bar = bar.child(gpui_kit::deferred(
                div().absolute().bottom_full().left_0().pb_2().child(menu),
            ));
        }
        Some(bar.into_any_element())
    }

    /// The active session's queued messages in tray order: the daemon's queue, then the local
    /// outbox. Rendering and keyboard navigation both index into this list.
    pub(crate) fn active_queued_tray_items(&self) -> Vec<QueuedTrayItem> {
        let Some(session) = &self.selection.selected_session else {
            return Vec::new();
        };
        let outbox_key = multibot_core::outbox::ChatOutbox::session_key(
            self.active_session_host(),
            session.agent,
            &session.id,
        );
        let shared = self.outbox.shared_chat_outbox.lock().ok();
        let outbox = shared
            .as_ref()
            .map(|shared| &shared.outbox)
            .unwrap_or(&self.outbox.chat_outbox);
        let entries: Vec<_> = outbox
            .entries
            .iter()
            .filter(|entry| entry.session_key == outbox_key)
            .cloned()
            .collect();
        // A prompt both waiting here and already queued on the daemon shows once.
        let local: HashSet<String> = entries
            .iter()
            .map(|entry| multibot_proto::queued_prompt_preview(&entry.text))
            .collect();
        self.chat_state
            .queued_prompts
            .get(&self.session_key_for(session))
            .into_iter()
            .flatten()
            .filter(|row| !local.contains(&multibot_proto::queued_prompt_preview(&row.preview)))
            .cloned()
            .map(QueuedTrayItem::Server)
            .chain(entries.into_iter().map(QueuedTrayItem::Local))
            .collect()
    }

    /// Moves a local queued message into the composer. A draft already there takes its place in
    /// the queue.
    pub(crate) fn edit_queued_entry(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.inputs.prompt_input.read(cx).value().to_string();
        if let Some(mut entry) = self.remove_queued_entry(id) {
            let text = std::mem::replace(&mut entry.text, draft.clone());
            if !draft.is_empty()
                && let Ok(mut shared) = self.outbox.shared_chat_outbox.lock()
            {
                let _ = shared.outbox.enqueue_entry(entry);
                if (shared.persist_to_disk || self.outbox.persist_outbox_to_disk)
                    && let Err(err) = shared.outbox.save()
                {
                    self.notice = Some(err.to_string());
                }
                self.outbox.chat_outbox = shared.outbox.clone();
            }
            self.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                let end = input.value().len();
                input.set_selected_range(end..end, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn render_composer(
        &mut self,
        root: gpui_kit::Stateful<gpui_kit::Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let lifecycle = self
            .selection
            .selected_session
            .as_ref()
            .map(|session| {
                self.sidebar_state.workspace_store.session_lifecycle(
                    &self.session_key_for(session),
                    session,
                    now_unix_ms(),
                )
            })
            .unwrap_or_default();
        let weak_mention = cx.entity().downgrade();
        let options = self.active_composer_options();
        let options_summary = [
            options.model.as_deref().map(|model| {
                let agent = self.selection.selected_session.as_ref().map_or_else(
                    || {
                        self.chat_state
                            .draft_session
                            .as_ref()
                            .map_or(AgentKind::Claude, |draft| draft.agent)
                    },
                    |s| s.agent,
                );
                let available = resolved_composer_models(
                    agent,
                    &self.provider_models(agent),
                    &self.provider_choices(),
                );
                picked_model_label(agent, model, &available)
            }),
            options.effort.map(|effort| {
                match effort {
                    EffortLevel::Low => "Low",
                    EffortLevel::Medium => "Medium",
                    EffortLevel::High => "High",
                    EffortLevel::Max => "Max",
                }
                .to_string()
            }),
            self.composer_effective_permission()
                .or(options.permission)
                .map(|permission| {
                    match permission {
                        PermissionLevel::Ask => "Ask",
                        PermissionLevel::Auto => "Auto",
                        PermissionLevel::FullAccess => "Full access",
                    }
                    .to_string()
                }),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let is_working = self.is_active_chat_working();
        let can_stop = is_working
            || self
                .selection
                .selected_session
                .as_ref()
                .is_some_and(|session| session.working || !session.subworkers.is_empty());
        let tray_items = self.active_queued_tray_items();
        let mut queue_bar = v_flex()
            .id("queued-messages-bar")
            .test_support()
            .max_h(px(180.0))
            .overflow_y_scroll()
            .track_scroll(&self.chat_state.queue_scroll_handle)
            // A click anywhere in the tray hands the keyboard back to the composer.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.chat_state.clear_queued_focus();
                    cx.notify();
                }),
            )
            .w_full()
            .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
            .mx_auto()
            .p_3()
            .gap_2()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .child(
                div().text_xs().child(
                    Label::new(format!("Queued messages · {}", tray_items.len()))
                        .text_color(theme::text_muted()),
                ),
            );
        // Server-queued and local rows share one layout: the preview, then muted icon actions.
        // Each kind numbers its own rows in element ids.
        let mut server_rows = 0;
        for (tray_index, item) in tray_items.iter().enumerate() {
            let focused = self.chat_state.focused_queued_idx == Some(tray_index);
            let force_id = item.id().to_string();
            let edit_id = force_id.clone();
            let remove_id = force_id.clone();
            let row = match item {
                QueuedTrayItem::Server(row) => {
                    let index = server_rows;
                    server_rows += 1;
                    render_queued_row(
                        format!("queue-preview-row-{index}"),
                        &format_queued_message_display(&row.preview),
                        &format!("queue-preview-{index}"),
                        focused,
                        vec![
                            queued_row_action(
                                format!("queue-preview-send-{index}"),
                                icons::ARROW_UP,
                                "Send now",
                                crate::icons::shortcut_tooltip("Send now", "chat.force_send")
                                    .into(),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.force_send_server_queued_prompt(&force_id);
                                cx.notify();
                            })),
                            queued_row_action(
                                format!("queue-preview-edit-{index}"),
                                icons::PENCIL,
                                "Edit queued message",
                                "Edit queued message".into(),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_server_queued_prompt(&edit_id, window, cx);
                            })),
                            queued_row_action(
                                format!("queue-preview-cancel-{index}"),
                                icons::TRASH_2,
                                REMOVE_QUEUED_LABEL,
                                REMOVE_QUEUED_LABEL.into(),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_server_queued_prompt(&remove_id);
                                cx.notify();
                            })),
                        ],
                    )
                }
                QueuedTrayItem::Local(entry) => {
                    let index = tray_index - server_rows;
                    render_queued_row(
                        format!("queue-row-{index}"),
                        &format_queued_message_display(&entry.text),
                        &format!("queue-entry-{index}"),
                        focused,
                        vec![
                            queued_row_action(
                                format!("queue-send-{index}"),
                                icons::ARROW_UP,
                                "Send now",
                                crate::icons::shortcut_tooltip("Send now", "chat.force_send")
                                    .into(),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.force_send_queued_entry(&force_id, cx);
                            })),
                            queued_row_action(
                                format!("queue-edit-{index}"),
                                icons::PENCIL,
                                "Edit queued message",
                                "Edit queued message".into(),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_queued_entry(&edit_id, window, cx);
                            })),
                            queued_row_action(
                                format!("queue-remove-{index}"),
                                icons::TRASH_2,
                                REMOVE_QUEUED_LABEL,
                                REMOVE_QUEUED_LABEL.into(),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_queued_entry(&remove_id);
                                cx.notify();
                            })),
                        ],
                    )
                }
            };
            queue_bar = queue_bar.child(row);
        }

        let permission_card = self.render_permission_card(window, cx);
        let geometry_view = cx.entity().downgrade();
        root
            .child(gpui_kit::canvas(move |bounds, _, cx| {
                let _ = geometry_view.update(cx, |this, cx| {
                    let height = f32::from(bounds.size.height);
                    if this.chat_state.composer_height != height {
                        this.chat_state.composer_height = height;
                        cx.notify();
                    }
                });
            }, |_, _, _, _| {}).absolute().inset_0().size_full())
            .when_some(permission_card, |el, card| el.child(card))
            .when_some(self.notice.clone(), |el, note| {
                el.child(
                    div()
                        .w_full()
                        .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                        .mx_auto()
                        .px_5()
                        .pb_1()
                        .child(
                            div()
                                .id("chat-composer-notice")
                                .test_support()
                                .w_full()
                                .px_3()
                                .py_1p5()
                                .rounded(RADIUS_ROW)
                                .bg(theme::bg_surface())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .text_xs()
                                .text_color(theme::text_secondary())
                                .child(div().child(note.clone()).test_text(note)),
                        ),
                )
            })
            .when_some(self.chat_state.reply_quote.clone(), |el, quote| {
                el.child(
                    div()
                        .w_full()
                        .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                        .mx_auto()
                        .px_5()
                        .pb_1()
                        .child(
                            h_flex()
                                .id("reply-quote-banner")
                                .w_full()
                                .px_3()
                                .py_1p5()
                                .justify_between()
                                .items_center()
                                .rounded(RADIUS_ROW)
                                .bg(theme::bg_surface())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .border_l_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_secondary())
                                        .truncate()
                                        .child(format!("Replying to: {}", quote.preview)),
                                )
                                .child(
                                    div()
                                        .id("dismiss-quote-btn")
                                        .tooltip(|window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                crate::icons::shortcut_tooltip("Cancel reply", "system.escape"),
                                            ).build(window, cx)
                                        })
                                        .role(Role::Button)
                                        .test_support()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(RADIUS_CHIP)
                                        .hover(|s| s.bg(theme::bg_hover()))
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.clear_reply_quote(cx);
                                            }),
                                        )
                                        .child(lucide_icon(icons::X, 12.0)),
                                ),
                        ),
                )
            })
            .when(lifecycle != multibot_core::workspaces::SessionLifecycle::Active, |el| el.child(
                h_flex().id("lifecycle-peek-banner").test_support().w_full().when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0))).mx_auto()
                    .px_4().py_2().gap_3().items_center().justify_between().rounded(RADIUS_ROW).bg(theme::bg_surface())
                    .child(div().text_xs().text_color(theme::text_muted()).child(
                        if lifecycle == multibot_core::workspaces::SessionLifecycle::Dissolved {
                            "Dissolved · Saved history · Agent stopped. Sending a prompt reactivates this chat."
                        } else { "Reading only · This chat stays out of Inbox until you move it back or send a message." }
                    ))
                    .child(div().id("move-chat-to-inbox").role(Role::Button).test_support().px_3().py_1p5()
                        .rounded(RADIUS_CHIP).bg(theme::bg_active_row()).cursor_pointer()
                        .child(if lifecycle == multibot_core::workspaces::SessionLifecycle::Dissolved { "Reactivate" } else { "Move to Inbox" })
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            if let Some(session) = &this.selection.selected_session {
                                let key = this.session_key_for(session);
                                this.reactivate_session_key(&key, cx);
                            }
                        })))
            ))
            .when(!tray_items.is_empty(), |el| el.child(div().w_full().px_5().pt_2().child(queue_bar)))
            .child(
                div().w_full().flex_shrink_0().px_5().pb_4().pt_2().child(
                    div().relative().w_full()
                        .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                        .mx_auto()
                        .when(self.chat_state.composer_menu_open, |el| el.child(
                            gpui_kit::deferred(div().absolute().bottom_full().left_0().pb(px(8.0))
                                .child(self.render_composer_options(cx)))
                        ))
                        .when_some(self.render_slash_picker(cx), |el, picker| el.child(crate::slash_picker::composer_popup(picker)))
                        .when_some(self.render_mention_picker(cx), |el, picker| el.child(crate::slash_picker::composer_popup(picker)))
                        .when_some(self.render_draft_session_bar(cx), |el, bar| el.child(bar))
                        .child(v_flex()
                        .id("chat-composer-pill")
                        .test_support()
                        .w_full()
                        .rounded(px(20.0))
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .when(!self.chat_state.pending_attachments.is_empty(), |el| {
                            el.child(self.render_staged_attachments(cx))
                        })
                        .when(!self.chat_state.pending_secrets.is_empty(), |el| {
                            el.child(self.render_pending_secrets(cx))
                        })
                        .child(h_flex().w_full().px_3().py_1p5().gap_2().items_center()
                        .child(
                            div()
                                .id("attach-file-btn")
                                .tooltip(|window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new("Attach, model & permissions")
                                        .build(window, cx)
                                })
                                .role(Role::Button)
                                .test_support()
                                .w(px(32.0))
                                .h(px(32.0))
                                .flex_shrink_0()
                                .rounded(RADIUS_CHIP)
                                .bg(theme::bg_hover())
                                .hover(|s| s.bg(theme::bg_active_row()))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .text_color(theme::text_secondary())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.chat_state.composer_menu_open = !this.chat_state.composer_menu_open;
                                        if this.chat_state.composer_menu_open
                                            && (this.active_composer_agent() == AgentKind::Pi
                                                // The daemon re-checks CLI versions when asked.
                                                || this
                                                    .connection
                                                    .host_cli_versions
                                                    .contains_key(this.active_session_host()))
                                            && let Some(tx) = this.active_session_tx()
                                        {
                                            let _ = tx.send(ClientRequest::ListHarnesses);
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(lucide_icon(icons::PLUS, 16.0)),
                        )
                        .when(!options_summary.is_empty(), |el| el.child(
                            div().id("composer-options-summary").test_support().text_xs()
                                .text_color(theme::text_muted()).child(options_summary.clone()).test_text(options_summary)
                        ))
                        .child(
                            div().id("prompt-input").test_support().flex_1().min_w_0().child(
                                Textarea::new(&self.inputs.prompt_input)
                                    .appearance(false)
                                    .token(move |ctx, _, cx| {
                                        let token = ctx.token();
                                        let element = if token.id().starts_with(QUOTE_TOKEN_PREFIX) {
                                            div().h(ctx.line_height()).line_height(ctx.line_height())
                                                .px_1().rounded(px(4.0))
                                                .text_color(theme::accent_blue())
                                                .bg(if ctx.is_selected() { rgba(0x3B82F644) } else { rgba(0x3B82F622) })
                                                .child(div().child(token.label().clone()).test_text(token.label().clone()))
                                        } else if !token.id().starts_with("skill:") && multibot_core::workspaces::parse_session_key(token.id()).is_some() {
                                            let favicon = weak_mention.upgrade().and_then(|view| {
                                                view.read(cx).render_session_favicon_image(token.id(), "composer-mention", 14.0)
                                            });
                                            crate::mention_picker::bare_mention(token.label().clone(), token.id(), ctx.line_height(), favicon)
                                        } else {
                                            div().h(ctx.line_height()).line_height(ctx.line_height())
                                                .when(token.id().starts_with("skill:"), |el| el
                                                    .text_color(theme::accent_blue())
                                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD))
                                                .child(div().child(token.label().clone()).test_text(token.label().clone()))
                                        };
                                        element.when(ctx.is_selected() && !token.id().starts_with(QUOTE_TOKEN_PREFIX), |el| el.bg(rgba(0x60A5FA24)))
                                    }),
                            ),
                        )
                        .child(self.render_dictation_control(cx))
                        .when(can_stop, |el| el.child(
                            Button::new("stop-agent")
                                .small()
                                .custom(ButtonCustomVariant::new(cx).foreground(theme::control_fg())
                                    .hover(theme::control_hover()).active(theme::control_hover()))
                                .size(px(32.0))
                                .rounded(RADIUS_CHIP)
                                .bg(theme::control_bg())
                                .text_color(theme::control_fg())
                                .icon(lucide_icon(icons::SQUARE_FILLED, 16.0))
                                .accessibility_label("Stop response")
                                .tooltip("Stop response")
                                .on_click(cx.listener(|this, _, _, cx| { this.interrupt_active_session(cx); })),
                        ))
                        .child(
                            Button::new("send-prompt")
                                .small()
                                .custom(ButtonCustomVariant::new(cx).foreground(theme::control_fg())
                                    .hover(theme::control_hover()).active(theme::control_hover()))
                                .size(px(32.0))
                                .rounded(RADIUS_CHIP)
                                .bg(theme::control_bg())
                                .text_color(theme::control_fg())
                                .icon(lucide_icon(icons::ARROW_UP, 16.0))
                                .accessibility_label(if is_working { "Queue" } else { "Send" })
                                .tooltip(if is_working { format!("{} ({} to force send)", crate::icons::shortcut_tooltip("Queue message", "chat.send"), multibot_keys::by_id("chat.force_send").unwrap().display) } else { crate::icons::shortcut_tooltip("Send message", "chat.send") })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.send_current_prompt(window, cx);
                                })),
                        ))),
                ),
            )
    }
}

#[cfg(test)]
mod active_options_tests {
    use super::*;

    #[test]
    fn composer_model_defaults_and_reported_aliases() {
        for (agent, raw, expected) in [
            (AgentKind::Claude, None, "opus"),
            (AgentKind::Codex, None, "gpt-6.1-sol"),
            (AgentKind::Antigravity, None, "gemini-4-neon"),
            (AgentKind::Claude, Some("CLAUDE-OPUS-4-6"), "opus"),
            (AgentKind::Claude, Some("claude-sonnet-4-6"), "sonnet"),
            (
                AgentKind::Claude,
                Some("claude-haiku-4-5"),
                "haiku",
            ),
            (
                AgentKind::Codex,
                Some("openai/gpt-6.1-sol-20261101"),
                "gpt-6.1-sol",
            ),
            (AgentKind::Codex, Some("openai/gpt-5.4-20261101"), "gpt-5.4"),
            (
                AgentKind::Codex,
                Some("gpt-5.3-codex-20261101"),
                "gpt-5.3-codex",
            ),
            (AgentKind::Codex, Some("custom-codex"), "custom-codex"),
            (
                AgentKind::Antigravity,
                Some("custom-agy-high"),
                "custom-agy-high",
            ),
            (AgentKind::Shell, Some("my-shell"), "my-shell"),
            (AgentKind::Pi, None, "System default"),
            (AgentKind::Cursor, None, "System default"),
        ] {
            let session = SessionSummary {
                model: raw.map(str::to_string),
                ..Default::default()
            };
            let available = resolved_composer_models(agent, &[], &[]);
            assert_eq!(
                effective_composer_model(
                    agent,
                    Some(&session),
                    &SessionOptions::default(),
                    &available
                ),
                expected
            );
            let options = SessionOptions {
                model: Some("explicit-custom".into()),
                ..Default::default()
            };
            assert_eq!(
                effective_composer_model(agent, Some(&session), &options, &available),
                "explicit-custom"
            );
        }
        for (_, id) in composer_models(AgentKind::Antigravity) {
            let session = SessionSummary {
                model: Some(format!("{id}-xhigh")),
                ..Default::default()
            };
            let available = resolved_composer_models(AgentKind::Antigravity, &[], &[]);
            assert_eq!(
                effective_composer_model(
                    AgentKind::Antigravity,
                    Some(&session),
                    &SessionOptions::default(),
                    &available
                ),
                *id
            );
        }
    }

    #[test]
    fn composer_offers_only_current_antigravity_models() {
        assert_eq!(
            composer_models(AgentKind::Antigravity),
            [
                ("Gemini 4 Neon", "gemini-4-neon"),
                ("Gemini 4 Carbon", "gemini-4-carbon"),
                ("Gemini Helium", "gemini-helium"),
                ("Gemini 4 Hydrogen", "gemini-4-hydrogen"),
                ("Orchestrator", "gemini-pro-orchestrator-neon"),
            ]
        );
    }

    #[test]
    fn composer_model_prefers_the_host_default_over_list_order() {
        let available = resolved_composer_models(
            AgentKind::Codex,
            &[
                ModelChoice {
                    agent: AgentKind::Codex,
                    id: "gpt-6.3-astra".into(),
                    label: "GPT-6.3-Astra".into(),
                    is_default: false,
                },
                ModelChoice {
                    agent: AgentKind::Codex,
                    id: "gpt-6.1-sol".into(),
                    label: "GPT-6.1-Sol".into(),
                    is_default: true,
                },
            ],
            &[],
        );
        let unreported = SessionSummary {
            agent: AgentKind::Codex,
            ..Default::default()
        };
        assert_eq!(
            effective_composer_model(
                AgentKind::Codex,
                Some(&unreported),
                &SessionOptions::default(),
                &available
            ),
            "gpt-6.1-sol"
        );
        // What the transcript actually reported still beats the host default.
        let reported = SessionSummary {
            model: Some("gpt-6.3-astra".into()),
            ..unreported
        };
        assert_eq!(
            effective_composer_model(
                AgentKind::Codex,
                Some(&reported),
                &SessionOptions::default(),
                &available
            ),
            "gpt-6.3-astra"
        );
    }

    fn live_models(agent: AgentKind, models: &[(&str, &str)]) -> Vec<ResolvedComposerModel> {
        let choices: Vec<_> = models
            .iter()
            .map(|(id, label)| ModelChoice {
                agent,
                id: (*id).into(),
                label: (*label).into(),
                is_default: false,
            })
            .collect();
        resolved_composer_models(agent, &choices, &[])
    }

    #[test]
    fn older_models_resolve_to_the_newest_listed_release_and_its_label() {
        let claude = live_models(
            AgentKind::Claude,
            &[
                ("claude-opus-5-6", "Opus 5.6"),
                ("claude-sonnet-5-6", "Sonnet 5.6"),
            ],
        );
        let antigravity = live_models(
            AgentKind::Antigravity,
            &[
                ("gemini-5-neon", "Gemini 5 Neon"),
                ("gemini-4-carbon", "Gemini 4 Carbon"),
                ("gemini-pro-orchestrator-neon", "Orchestrator"),
            ],
        );
        for (agent, available, old, id, label) in [
            (
                AgentKind::Claude,
                &claude,
                "claude-opus-5-5",
                "claude-opus-5-6",
                "Opus 5.6",
            ),
            (
                AgentKind::Claude,
                &claude,
                "Opus 5.5",
                "claude-opus-5-6",
                "Opus 5.6",
            ),
            (
                AgentKind::Claude,
                &claude,
                "opus",
                "claude-opus-5-6",
                "Opus 5.6",
            ),
            (
                AgentKind::Antigravity,
                &antigravity,
                "gemini-4-neon-high",
                "gemini-5-neon",
                "Gemini 5 Neon",
            ),
            (
                AgentKind::Antigravity,
                &antigravity,
                "gemini-pro-orchestrator-neon",
                "gemini-pro-orchestrator-neon",
                "Orchestrator",
            ),
        ] {
            let session = SessionSummary {
                agent,
                model: Some(old.into()),
                ..Default::default()
            };
            assert_eq!(
                effective_composer_model(
                    agent,
                    Some(&session),
                    &SessionOptions::default(),
                    available
                ),
                id,
                "reported {old}"
            );
            let options = SessionOptions {
                model: Some(old.into()),
                ..Default::default()
            };
            assert_eq!(
                effective_composer_model(agent, None, &options, available),
                id,
                "picked {old}"
            );
            assert_eq!(picked_model_label(agent, old, available), label);
        }
        assert_eq!(
            effective_composer_effort(
                AgentKind::Antigravity,
                None,
                &SessionOptions {
                    model: Some("gemini-4-neon".into()),
                    ..Default::default()
                },
                &antigravity
            ),
            EffortLevel::High
        );
    }

    #[test]
    fn a_release_the_host_does_not_list_yet_keeps_its_own_name() {
        let available = live_models(AgentKind::Claude, &[("claude-opus-5-6", "Opus 5.6")]);
        let session = SessionSummary {
            model: Some("Opus 5.7".into()),
            ..Default::default()
        };
        assert_eq!(
            effective_composer_model(
                AgentKind::Claude,
                Some(&session),
                &SessionOptions::default(),
                &available
            ),
            "Opus 5.7"
        );
    }

    #[test]
    fn composer_effort_precedence_and_agent_defaults() {
        for (model, expected) in [
            ("gemini-4-neon", EffortLevel::High),
            ("gemini-helium", EffortLevel::High),
            ("gemini-4-hydrogen", EffortLevel::High),
            ("claude-opus-5-5", EffortLevel::High),
            ("gemini-4-carbon", EffortLevel::Medium),
            ("gemini-4-argon", EffortLevel::Medium),
            ("claude-sonnet-5-5", EffortLevel::Medium),
            ("gemini-3.8-flash", EffortLevel::Medium),
            ("gemini-pro-orchestrator-neon", EffortLevel::Medium),
            ("gpt-oss-120b-medium", EffortLevel::Medium),
            ("gemini-4-neon-low", EffortLevel::Low),
            ("gemini-4-neon-medium", EffortLevel::Medium),
            ("gemini-4-neon-high", EffortLevel::High),
            ("gemini-4-neon-xhigh", EffortLevel::Max),
        ] {
            let mut session = SessionSummary {
                model: Some(model.into()),
                ..Default::default()
            };
            let mut options = SessionOptions::default();
            let available: Vec<ResolvedComposerModel> = Vec::new();
            assert_eq!(
                effective_composer_effort(AgentKind::Antigravity, Some(&session), &options, &available),
                expected,
                "{model}"
            );
            session.effort = Some(EffortLevel::Low);
            assert_eq!(
                effective_composer_effort(AgentKind::Antigravity, Some(&session), &options, &available),
                EffortLevel::Low
            );
            options.effort = Some(EffortLevel::High);
            assert_eq!(
                effective_composer_effort(AgentKind::Antigravity, Some(&session), &options, &available),
                EffortLevel::High
            );
        }
        for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity] {
            let available = resolved_composer_models(agent, &[], &[]);
            assert_eq!(
                effective_composer_effort(agent, None, &SessionOptions::default(), &available),
                if agent == AgentKind::Antigravity {
                    EffortLevel::High
                } else {
                    EffortLevel::Medium
                }
            );
        }
        let options = SessionOptions {
            model: Some("claude-opus-5-5".into()),
            ..Default::default()
        };
        let available = resolved_composer_models(AgentKind::Antigravity, &[], &[]);
        assert_eq!(
            effective_composer_effort(AgentKind::Antigravity, None, &options, &available),
            EffortLevel::High
        );
        assert_eq!(
            composer_model_label(AgentKind::Claude, "claude-haiku-4-5"),
            "claude haiku 4 5"
        );
        assert_eq!(
            composer_model_label(AgentKind::Codex, "gpt-6.1-sol"),
            "GPT-6.1 Sol"
        );
    }
}
