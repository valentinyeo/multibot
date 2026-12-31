use super::*;

/// The request name an older daemon could not decode, from serde's "unknown variant" error.
fn extract_unknown_variant(message: &str) -> Option<&str> {
    let (_, rest) = message.split_once("unknown variant `")?;
    rest.split_once('`').map(|(variant, _)| variant)
}

fn feature_label_for_request_variant(variant: &str) -> &'static str {
    match variant {
        "set_session_proactive" => "Proactive mode",
        "voice_turn" => "Voice mode",
        "stage_secrets" => "Safe secrets",
        "rewind_session" => "Rewind",
        "host_helper" => "Local Helper",
        "switch_harness" => "Switch harness",
        "fork_session" => "Fork chat",
        "force_send_queued_prompt" | "cancel_queued_prompt" => "Prompt queue controls",
        _ => "This feature",
    }
}

fn format_server_error_notice(
    host_label: &str,
    daemon_version: Option<&str>,
    code: &str,
    message: &str,
) -> String {
    let Some(variant) = extract_unknown_variant(message).filter(|_| code == "bad_request") else {
        return format!("[{code}] {message}");
    };
    let feature = feature_label_for_request_variant(variant);
    match daemon_version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(ver) => format!(
            "{feature} needs a newer {host_label} hub (running v{ver}, app is v{}). Update or restart the server hub, then retry.",
            multibot_proto::build_version()
        ),
        None => format!(
            "{feature} needs a newer {host_label} hub. Update or restart the server hub, then retry."
        ),
    }
}

impl MultibotView {
    fn daemon_version_for_host(&self, host_label: &str) -> Option<&str> {
        self.connection
            .host_statuses
            .iter()
            .find(|host| host.host_label == host_label)
            .and_then(|host| host.daemon_version.as_deref())
            .or_else(|| {
                // The summary version belongs to `connected_host`, not to every server.
                (host_label == self.current_host_label())
                    .then_some(self.connection.daemon_version.as_deref())
                    .flatten()
            })
    }

    /// Routes the answer to a `StageSecrets` request to the window that asked. Returns true for
    /// every such answer, so no other window reports it.
    pub(crate) fn handle_secret_stage_event(
        &mut self,
        host_label: &str,
        event: &ServerEvent,
    ) -> bool {
        match event {
            ServerEvent::SecretsStaged {
                request_id,
                references,
            } => self
                .chat_state
                .finish_secret_stage(request_id, Ok(references.clone())),
            ServerEvent::Error { code, message } if code == "stage_secrets_failed" => {
                if let Some((request_id, reason)) = message.split_once(": ") {
                    self.chat_state
                        .finish_secret_stage(request_id, Err(reason.to_string()));
                }
            }
            // A hub from before `StageSecrets` answers without the request id.
            ServerEvent::Error { code, message }
                if code == "bad_request"
                    && extract_unknown_variant(message) == Some("stage_secrets") =>
            {
                let reason = format_server_error_notice(
                    host_label,
                    self.daemon_version_for_host(host_label),
                    code,
                    message,
                );
                self.chat_state
                    .fail_secret_stage_on_host(host_label, reason);
            }
            _ => return false,
        }
        true
    }

    /// Marks the open chat read, then saves and syncs. Returns whether its boundary moved.
    fn mark_open_session_read(
        &mut self,
        session: &SessionSummary,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = self.session_key_for(session);
        let store = &mut self.sidebar_state.workspace_store;
        let previous = store.unread_boundaries.get(&key).cloned();
        store.mark_session_read(&key, session);
        if store.unread_boundaries.get(&key) == previous.as_ref() {
            return false;
        }
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        true
    }

    /// Records window focus. Replies that arrived while the window was in the background are
    /// read once the user comes back to the open chat.
    pub(crate) fn window_activation_changed(&mut self, active: bool, cx: &mut Context<Self>) {
        self.window_active = active;
        if !active || self.main_surface != MainSurface::Chat {
            return;
        }
        let Some(session) = self.selection.selected_session.clone() else {
            return;
        };
        let key = self.session_key_for(&session);
        let store = &self.sidebar_state.workspace_store;
        // Returning to the window must not undo the user's own "mark unread".
        let marked_unread = store
            .unread_boundaries
            .get(&key)
            .is_some_and(|boundary| boundary.manual_unread == Some(true));
        if marked_unread || !store.is_session_unread(&key, &session) {
            return;
        }
        self.capture_smart_section_for_selection(&key, &session);
        if self.mark_open_session_read(&session, cx) {
            cx.notify();
        }
    }

    /// Handles daemon `ServerEvent`s fanned out from the App-scoped connection consumer (or from
    /// another `Ctrl+N` window in tests) uniformly across ALL open windows without spurious redraws.
    pub(crate) fn handle_daemon_server_event_with_hint(
        &mut self,
        host_label: &str,
        event: ServerEvent,
        is_older_page_hint: bool,
        cx: &mut Context<Self>,
    ) {
        if self.handle_secret_stage_event(host_label, &event) {
            return;
        }
        let background_noop = if let ServerEvent::SessionUpdated { session } = &event {
            self.main_surface == MainSurface::Chat
                && !self
                    .selection
                    .selected_session
                    .as_ref()
                    .is_some_and(|selected| {
                        self.active_session_host() == host_label
                            && selected.id == session.id
                            && selected.agent == session.agent
                    })
                && self
                    .connection
                    .host_sessions
                    .iter()
                    .find(|(host, old)| {
                        host == host_label && old.id == session.id && old.agent == session.agent
                    })
                    .is_some_and(|(_, old)| super::sessions::session_sidebar_eq(old, session))
        } else {
            false
        };
        self.sync_from_shared_store(cx);
        let first_sessions = matches!(event, ServerEvent::Sessions { .. })
            && !self.list_order.hydrated_hosts.contains(host_label);
        if !background_noop {
            self.observe_list_event(host_label, &event, cx);
        }
        if first_sessions {
            self.refresh_startup_selection(host_label);
        }
        if !is_older_page_hint {
            self.observe_turn_event(host_label, &event);
        }
        let previous_notice = self.notice.clone();
        let should_flush = self.handle_outbox_event(host_label, &event);
        if matches!(
            &event,
            ServerEvent::SendAccepted { detail, .. } if detail.starts_with("cross_session: ")
        ) {
            if should_flush {
                self.flush_outbox_for_host(host_label);
            }
            return;
        }
        if let ServerEvent::Error { code, message } = &event
            && code == "cross_session_failed"
        {
            let (id, reason) = message
                .split_once(": ")
                .unwrap_or(("session", message.as_str()));
            let title = self
                .connection
                .host_sessions
                .iter()
                .find(|(host, session)| host == host_label && session.id == id)
                .map(|(_, session)| session.title.as_str())
                .or_else(|| {
                    self.connection
                        .sessions
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| s.title.as_str())
                })
                .unwrap_or(id);
            self.notice = Some(format!("Could not deliver to {title}: {reason}"));
            if should_flush {
                self.flush_outbox_for_host(host_label);
            }
            cx.notify();
            return;
        }
        // A failed create may come from a server other than the draft's current one.
        if let ServerEvent::Error { code, message } = &event
            && code == "create_project_failed"
            && self.on_create_project_failed(host_label)
        {
            self.notice = Some(message.clone());
            if should_flush {
                self.flush_outbox_for_host(host_label);
            }
            cx.notify();
            return;
        }
        let matches_active_host = self
            .selection
            .selected_session_host
            .as_deref()
            .is_none_or(|h| h == host_label);
        if !matches_active_host
            && matches!(
                &event,
                ServerEvent::History { .. }
                    | ServerEvent::HistoryAppend { .. }
                    | ServerEvent::SearchResults { .. }
                    | ServerEvent::PromptStatus { .. }
                    | ServerEvent::PromptQueueSnapshot { .. }
                    | ServerEvent::SendAccepted { .. }
                    | ServerEvent::Commands { .. }
                    | ServerEvent::Error { .. }
            )
        {
            if should_flush {
                self.flush_outbox_for_host(host_label);
            }
            return;
        }
        let mut changed = self.notice != previous_notice;
        match event {
            ServerEvent::PermissionRequest { .. } | ServerEvent::PermissionResolved { .. } => {
                changed = true;
            }
            ServerEvent::CrashRecorded { .. }
            | ServerEvent::HostHelperResult { .. }
            | ServerEvent::HostHelperCall { .. }
            | ServerEvent::BridgeMachines { .. }
            | ServerEvent::BridgeStreamOpen { .. }
            | ServerEvent::BridgeStreamData { .. }
            | ServerEvent::BridgeStreamClose { .. }
            | ServerEvent::RepoFavicon { .. }
            | ServerEvent::SecretsStaged { .. }
            | ServerEvent::Unknown => {}
            ServerEvent::UsageLimits { .. } => changed |= self.is_usage_tab_visible(),
            ServerEvent::ProjectDirReady {
                path,
                created,
                cloned,
            } => {
                changed |= self.on_project_dir_ready(host_label, path, created, cloned, cx);
            }
            ev @ (ServerEvent::Rooms { .. }
            | ServerEvent::RoomCreated { .. }
            | ServerEvent::RoomUpdated { .. }
            | ServerEvent::RoomDeleted { .. }
            | ServerEvent::RoomHistory { .. }
            | ServerEvent::RoomMessageAppend { .. }) => {
                changed = self.on_room_event(host_label, &ev, cx);
            }
            ServerEvent::BrowserCommand {
                request_id,
                session_id,
                binding_id,
                command,
            } => {
                self.handle_browser_command(
                    host_label,
                    &session_id,
                    &binding_id,
                    request_id,
                    command,
                );
                return;
            }
            ServerEvent::HelloAck { .. } => {
                // A reconnect may reach another daemon build; its first snapshot re-earns trust.
                self.chat_state.queue_snapshot_hosts.remove(host_label);
                self.request_project_dirs();
                self.rebind_browsers(host_label);
                self.flush_outbox_for_host(host_label);
                self.request_visible_usage_limits(cx);
                if matches_active_host && let Some(ref sel) = self.selection.selected_session {
                    self.request_daemon_commands(sel.agent, sel.cwd.clone());
                } else if matches_active_host {
                    self.request_draft_commands();
                }
            }
            ServerEvent::ProjectDirs {
                directories,
                git_remotes,
                github_repos,
            } => {
                self.connection
                    .host_project_dirs
                    .insert(host_label.into(), directories);
                self.connection
                    .host_project_remotes
                    .insert(host_label.into(), git_remotes);
                self.connection
                    .host_github_repos
                    .insert(host_label.into(), github_repos);
                changed = self.active_modal == ActiveModal::Palette
                    && matches!(
                        self.palette_state.mode,
                        crate::palette::PaletteMode::DraftProjectPicker { .. }
                            | crate::palette::PaletteMode::DraftCloneTarget { .. }
                            | crate::palette::PaletteMode::ManageWorkspaceFolders { .. }
                    );
            }
            ServerEvent::Sessions { .. } => {
                if self.main_surface == MainSurface::Chat
                    && self.selection.selected_session.is_none()
                    && self.chat_state.draft_session.is_none()
                    && self.rooms.open.is_none()
                    && let Some(first) = self
                        .connection
                        .sessions
                        .iter()
                        .find(|s| {
                            self.sidebar_state.workspace_store.session_lifecycle(
                                &self.session_key_for(s),
                                s,
                                now_unix_ms(),
                            ) == multibot_core::workspaces::SessionLifecycle::Active
                        })
                        .cloned()
                {
                    let host = self.host_for_summary(&first);
                    self.open_session_on_host(host, first, false, cx);
                }
                self.flush_outbox_for_host(host_label);
            }
            ServerEvent::SessionUpdated { session } => {
                if matches_active_host && !session.working {
                    changed |= self.clear_answered_queued_prompts(&session.id);
                }
                if matches_active_host
                    && self
                        .selection
                        .selected_session
                        .as_ref()
                        .is_some_and(|s| s.id == session.id && s.agent == session.agent)
                    && self.main_surface == MainSurface::Chat
                    && self.window_active
                {
                    changed |= self.mark_open_session_read(&session, cx);
                }
            }
            ServerEvent::Harnesses {
                choices,
                models,
                cli_versions,
            } => {
                self.store_host_harnesses(host_label, choices, models, cli_versions);
                changed = self.chat_state.composer_menu_open
                    || self.chat_state.draft_session.as_ref().is_some_and(|draft| {
                        draft.open_picker == Some(crate::chat_view::DraftPicker::Harness)
                    })
                    || (self.active_modal == ActiveModal::Palette
                        && matches!(
                            self.palette_state.mode,
                            crate::palette::PaletteMode::ProviderPicker
                        ));
            }
            ServerEvent::HarnessSwitched { previous, session } => {
                self.apply_harness_switch(host_label, previous, session, cx);
                changed = true;
            }
            ServerEvent::SessionForked { source_id, session } => {
                self.apply_session_forked(host_label, source_id, session, cx);
                changed = true;
            }
            ServerEvent::SessionSpawned { session } => {
                if (self.selection.pending_spawn_open
                    && self
                        .selection
                        .pending_spawn_host
                        .as_deref()
                        .is_none_or(|h| h == host_label))
                    || (self.selection.selected_session.is_none()
                        && self.chat_state.draft_session.is_none()
                        && self.rooms.open.is_none())
                {
                    self.selection.pending_spawn_open = false;
                    self.selection.pending_spawn_host = None;
                    let pending_workspace = self.selection.pending_spawn_workspace_id.take();
                    if let Some(options) = self.chat_state.pending_spawn_options.take() {
                        let key = canonical_session_key(host_label, session.agent, &session.id);
                        self.chat_state.composer_options.insert(key, options);
                    }
                    // Assign the workspace before opening so the new row is on screen.
                    if let Some(ws_id) = pending_workspace
                        && self
                            .sidebar_state
                            .workspace_store
                            .is_real_workspace_id(&ws_id)
                    {
                        let key = canonical_session_key(host_label, session.agent, &session.id);
                        self.sidebar_state
                            .workspace_store
                            .assign_session_workspace(&key, &ws_id);
                        self.persist_workspace_store_if_enabled();
                        self.sync_workspace_to_shared(cx);
                    }
                    self.open_session_on_host(host_label.to_string(), session, false, cx);
                }
            }
            ev @ ServerEvent::History { .. } => {
                if self.selection.selected_session.is_none() {
                    return;
                }
                let session_id = match &ev {
                    ServerEvent::History { session_id, .. } => session_id.clone(),
                    _ => unreachable!(),
                };
                changed = self.apply_history_event(ev, is_older_page_hint);
                if changed {
                    self.auto_backfill_history(cx);
                }
                changed |= self.clear_answered_queued_prompts(&session_id);
            }
            ev @ ServerEvent::HistoryAppend { .. } => {
                if self.selection.selected_session.is_some() {
                    let session_id = match &ev {
                        ServerEvent::HistoryAppend { session_id, .. } => session_id.clone(),
                        _ => unreachable!(),
                    };
                    let (vis, _) = self.apply_history_append_event(ev);
                    changed |= vis;
                    changed |= self.clear_answered_queued_prompts(&session_id);
                }
            }
            ServerEvent::Commands {
                agent,
                cwd: _,
                items,
            } => {
                self.slash_picker_state.set_daemon_commands(agent, items);
                changed = true;
            }
            ServerEvent::SearchResults {
                request_id,
                session_id,
                hits,
                truncated,
            } => {
                if self.history.remote_search_request_id.as_deref() == Some(request_id.as_str())
                    && self
                        .selection
                        .selected_session
                        .as_ref()
                        .is_some_and(|s| s.id == session_id)
                {
                    self.history.remote_search_hits = hits;
                    self.history.remote_search_truncated = truncated;
                    let current_oldest = self
                        .history
                        .active_switch_token
                        .as_ref()
                        .and_then(|t| self.history.chat_cache.get(&t.key))
                        .map(|c| c.oldest_offset)
                        .unwrap_or(0);
                    if self.chat_state.find_matches.is_empty()
                        && self
                            .history
                            .remote_search_hits
                            .iter()
                            .any(|h| h.byte_offset < current_oldest)
                    {
                        self.load_older_history(cx);
                    }
                    changed = true;
                }
            }
            ServerEvent::SendAccepted { .. } => {
                if self.selection.last_dispatched_prompt.is_some() {
                    self.selection.last_dispatched_prompt = None;
                    changed = true;
                }
            }
            ServerEvent::PromptQueueSnapshot { session_id, items } => {
                self.apply_queue_snapshot(host_label, &session_id, items);
                changed = true;
            }
            ServerEvent::PromptStatus {
                session_id,
                message_id,
                status,
                detail,
                preview,
            } => {
                self.track_queued_prompt(&session_id, &message_id, &status, preview.as_deref());
                if matches_active_host
                    && self
                        .selection
                        .selected_session
                        .as_ref()
                        .is_some_and(|s| s.id == session_id)
                {
                    match status.as_str() {
                        "failed" => {
                            let (msg_id, text) = if !message_id.is_empty() {
                                let matched_text = self
                                    .selection
                                    .last_dispatched_prompt
                                    .as_ref()
                                    .filter(|(id, _)| id == &message_id)
                                    .map(|(_, t)| t.clone())
                                    .or_else(|| {
                                        self.history
                                            .messages
                                            .iter()
                                            .rev()
                                            .find(|m| m.id == message_id)
                                            .map(|m| m.text.clone())
                                    })
                                    .unwrap_or_default();
                                if self
                                    .selection
                                    .last_dispatched_prompt
                                    .as_ref()
                                    .is_some_and(|(id, _)| id == &message_id)
                                {
                                    self.selection.last_dispatched_prompt = None;
                                }
                                (message_id, matched_text)
                            } else {
                                self.selection.last_dispatched_prompt.take().unwrap_or((
                                    format!("failed-{}", self.history.messages.len()),
                                    String::new(),
                                ))
                            };
                            let reason = if detail.trim().is_empty() {
                                "Message delivery failed".to_string()
                            } else {
                                detail
                            };
                            self.notice = Some(reason.clone());
                            self.record_send_failure(msg_id, text, reason, cx);
                            changed = true;
                        }
                        "cancelled" => {
                            self.notice = Some("Cancelled prompt.".to_string());
                            changed = true;
                        }
                        "sent" => {
                            self.selection.last_dispatched_prompt = None;
                        }
                        "queued" | "forcing" => {
                            changed = true;
                        }
                        "not_found" if !detail.is_empty() => {
                            self.notice = Some(detail);
                            changed = true;
                        }
                        _ => {}
                    }
                }
            }
            ev @ ServerEvent::Error { .. } => {
                let ServerEvent::Error {
                    ref code,
                    ref message,
                } = ev
                else {
                    unreachable!();
                };
                if code == "read_history_failed" {
                    self.history.pending_older_page_before.clear();
                }
                if (code == "read_history_failed" || code == "watch_failed")
                    && let Some(token) = self.history.active_switch_token.clone()
                {
                    let _ = self
                        .history
                        .chat_cache
                        .reconcile_server_event(&token, "", &ev);
                }
                if code == "send_failed" {
                    if let Some((msg_id, text)) = self.selection.last_dispatched_prompt.take() {
                        self.record_send_failure(msg_id, text, message.clone(), cx);
                    } else if let Some(session) = &self.selection.selected_session {
                        let key = self.session_key_for(session);
                        self.finish_turn_without_reply(&key, "Message delivery failed");
                    }
                }
                if code == "switch_harness_failed" {
                    self.chat_state.pending_harness_switch = None;
                }
                // An older hub answers `/fork` with `bad_request`.
                if code == "fork_session_failed" || code == "bad_request" {
                    self.chat_state.pending_fork = None;
                }
                self.notice = Some(format_server_error_notice(
                    host_label,
                    self.daemon_version_for_host(host_label),
                    code,
                    message,
                ));
                changed = true;
            }
            // Session list / archive / interrupt metadata events are already applied via SharedAppStore.
            ServerEvent::Pong { .. }
            | ServerEvent::SessionArchived { .. }
            | ServerEvent::SessionInterrupted { .. } => {}
            ServerEvent::VoiceTurnReply {
                request_id,
                reply,
                error,
            } => {
                self.handle_voice_turn_reply(&request_id, &reply, error.as_deref(), cx);
            }
            ServerEvent::VoiceTranscriptSaved {
                session_id,
                turn_count,
                ..
            } => {
                self.on_voice_transcript_saved(host_label, session_id, turn_count, cx);
            }
            ev @ ServerEvent::SessionRewound { .. } => {
                changed |= self.on_session_rewound(host_label, ev, cx);
            }
        }
        // Reconcile the completed turn before starting the next queued prompt.
        if should_flush {
            self.flush_outbox_for_host(host_label);
        }
        self.sync_busy_dots_timer(cx);
        if changed {
            self.cleanup_unmounted_surface_state();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::format_server_error_notice;

    #[test]
    fn unknown_request_becomes_one_plain_english_line() {
        let app = multibot_proto::build_version();
        for prefix in ["Invalid request JSON: ", ""] {
            let raw = format!(
                "{prefix}unknown variant `set_session_proactive`, expected one of `hello`, `ping` at line 1 column 29"
            );
            assert_eq!(
                format_server_error_notice("contabo", Some("0.1.834"), "bad_request", &raw),
                format!(
                    "Proactive mode needs a newer contabo hub (running v0.1.834, app is v{app}). Update or restart the server hub, then retry."
                )
            );
            for version in [None, Some(" ")] {
                assert_eq!(
                    format_server_error_notice("contabo", version, "bad_request", &raw),
                    "Proactive mode needs a newer contabo hub. Update or restart the server hub, then retry."
                );
            }
        }
    }

    #[test]
    fn unknown_future_request_uses_a_generic_name() {
        assert_eq!(
            format_server_error_notice(
                "contabo",
                None,
                "bad_request",
                "unknown variant `teleport`, expected `ping`"
            ),
            "This feature needs a newer contabo hub. Update or restart the server hub, then retry."
        );
    }

    #[test]
    fn other_errors_keep_their_code_and_message() {
        for (code, message) in [
            ("bad_request", "missing field `session_id`"),
            ("bad_request", "unknown variant `cut off"),
            ("send_failed", "unknown variant `voice_turn`"),
            ("send_failed", "delivery failed"),
        ] {
            assert_eq!(
                format_server_error_notice("contabo", Some("0.1.834"), code, message),
                format!("[{code}] {message}")
            );
        }
    }
}
