use super::*;
use crate::chat_view::{DraftSession, SessionDraft};
use gpui_kit::base::TextSelection;
use multibot_proto::{LocalWindowsShell, SessionOptions};
use std::path::Path;

pub(crate) fn session_sidebar_eq(a: &SessionSummary, b: &SessionSummary) -> bool {
    a.title == b.title
        && a.working == b.working
        && a.subworkers.len() == b.subworkers.len()
        && a.archived == b.archived
        && a.waiting_for_permission == b.waiting_for_permission
        && a.blocked_reason == b.blocked_reason
        && a.needs_attention == b.needs_attention
        && a.escalation == b.escalation
        && a.last_assistant_id == b.last_assistant_id
        && a.last_assistant_ms == b.last_assistant_ms
        && a.repo_favicon_hash == b.repo_favicon_hash
        && a.workspace == b.workspace
        && a.shell_attached == b.shell_attached
        && a.proactive == b.proactive
}

impl MultibotView {
    pub(crate) fn session_list_changes(
        &self,
        next: &[(String, SessionSummary)],
        fallback: &[SessionSummary],
    ) -> (bool, bool) {
        if self.connection.host_sessions == next && self.connection.sessions == fallback {
            return (false, false);
        }
        if self.main_surface != MainSurface::Chat {
            return (
                self.connection.host_sessions != next || self.connection.sessions != fallback,
                false,
            );
        }
        fn snapshot<'a>(
            host_sessions: &'a [(String, SessionSummary)],
            sessions: &'a [SessionSummary],
            fallback_host: &str,
        ) -> HashMap<String, &'a SessionSummary> {
            if host_sessions.is_empty() {
                sessions
                    .iter()
                    .map(|s| (canonical_session_key(fallback_host, s.agent, &s.id), s))
                    .collect()
            } else {
                host_sessions
                    .iter()
                    .map(|(h, s)| (canonical_session_key(h, s.agent, &s.id), s))
                    .collect()
            }
        }
        let previous = snapshot(
            &self.connection.host_sessions,
            &self.connection.sessions,
            self.active_session_host(),
        );
        let next = snapshot(next, fallback, self.active_session_host());
        let active = self
            .selection
            .selected_session
            .as_ref()
            .map(|s| self.session_key_for(s));
        let mut immediate = false;
        let mut sidebar = false;
        for key in previous.keys().chain(next.keys()) {
            let before = previous.get(key);
            let after = next.get(key);
            if active.as_ref() == Some(key) {
                immediate |= before != after;
            } else {
                sidebar |= match (before, after) {
                    (Some(a), Some(b)) => !session_sidebar_eq(a, b),
                    _ => true,
                };
            }
        }
        (immediate, sidebar)
    }

    pub(crate) fn notify_sidebar_after_typing(&mut self, cx: &mut Context<Self>) {
        if self.chat_state.sidebar_notify_timer.is_some() {
            return;
        }
        let quiet_period = Duration::from_millis(300);
        let remaining = self
            .chat_state
            .last_composer_keystroke_at
            .and_then(|last| {
                quiet_period.checked_sub(
                    cx.background_executor()
                        .now()
                        .saturating_duration_since(last),
                )
            })
            .filter(|remaining| !remaining.is_zero());
        if self.main_surface != MainSurface::Chat || remaining.is_none() {
            cx.notify();
            return;
        }
        let timer = cx.background_executor().timer(remaining.unwrap());
        self.chat_state.sidebar_notify_timer = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |view, cx| {
                view.chat_state.sidebar_notify_timer = None;
                view.notify_sidebar_after_typing(cx);
            });
        }));
    }

    fn switch_session_draft(&mut self, incoming: Option<String>, cx: &mut Context<Self>) {
        let outgoing = self
            .selection
            .selected_session
            .as_ref()
            .map(|s| self.session_key_for(s));
        if outgoing == incoming && incoming.is_some() {
            return;
        }
        self.chat_state.clear_secrets();
        self.chat_state.sidebar_notify_timer = None;
        self.chat_state.last_composer_keystroke_at = None;
        self.chat_state.markdown_cache.borrow_mut().clear();
        self.clear_chat_images = true;
        self.chat_state.image_fetch_state = HashMap::new();
        self.chat_state.file_fetch_state = HashMap::new();
        self.chat_state.reset_attachment_memo();
        if let Some(key) = outgoing {
            // A second switch may arrive before render has applied the first restore.
            let mut draft = SessionDraft {
                content: self
                    .chat_state
                    .pending_draft_content
                    .take()
                    .unwrap_or_else(|| self.inputs.prompt_input.read(cx).content()),
                reply_quote: self.chat_state.reply_quote.take(),
                quoted_snippets: std::mem::take(&mut self.chat_state.quoted_snippets),
                pending_attachments: std::mem::take(&mut self.chat_state.pending_attachments),
            };
            draft.quoted_snippets.retain(|snippet| {
                draft
                    .content
                    .tokens()
                    .iter()
                    .any(|span| span.token().id().as_ref() == snippet.token_id())
            });
            if draft == SessionDraft::default() {
                self.chat_state.session_drafts.remove(&key);
            } else {
                self.chat_state.session_drafts.insert(key, draft);
            }
        }
        if let Some(handle) = self.chat_state.interaction_window {
            TextSelection::clear_for_window(handle.window_id(), cx);
        }
        self.chat_state.interaction_session_key = None;
        let draft = incoming
            .as_ref()
            .and_then(|key| self.chat_state.session_drafts.get(key))
            .cloned()
            .unwrap_or_default();
        self.chat_state.pending_draft_content = Some(draft.content);
        self.chat_state.pending_composer_restore = None;
        self.chat_state.reply_quote = draft.reply_quote;
        self.chat_state.quoted_snippets = draft.quoted_snippets;
        self.chat_state.pending_attachments = draft.pending_attachments;
        self.chat_state.image_viewer = None;
        self.chat_state.selection_quote_popover = None;
        self.chat_state.stop_drag_selection();
        self.chat_state.close_message_menu();
    }

    pub(crate) fn apply_pending_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.chat_state.pending_draft_content.take() {
            self.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    pub(crate) fn apply_pending_composer_restore(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = self.chat_state.pending_composer_restore.take() {
            self.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
    }

    /// The daemon rolled the open chat back to just before one of its messages. That message
    /// returns to the composer, local rows for the dropped turns go, and the chat is watched
    /// again from its rewound transcript.
    pub(crate) fn on_session_rewound(
        &mut self,
        host_label: &str,
        event: ServerEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let ServerEvent::SessionRewound {
            session_id,
            agent,
            restored_text,
            new_session_id,
            new_source_path,
            ..
        } = event
        else {
            return false;
        };
        // The chat may be off screen by now, but its hidden terminal still follows the new id.
        if let Some(new_id) = &new_session_id {
            self.terminal.move_scope(
                &canonical_session_key(host_label, agent, &session_id),
                &canonical_session_key(host_label, agent, new_id),
            );
        }
        let Some(selected) = self
            .selection
            .selected_session
            .clone()
            .filter(|s| s.id == session_id && s.agent == agent)
        else {
            return false;
        };
        let host = self.active_session_host().to_string();
        if host != host_label {
            return false;
        }
        let key = canonical_session_key(&host, agent, &session_id);
        self.chat_state.queued_prompts.remove(&key);
        self.history.pending_sent_messages.remove(&key);
        for message in &self.history.messages {
            self.chat_state.failed_sends.remove(&message.id);
        }
        self.chat_state.close_message_menu();
        self.chat_state.clear_nav_focus();
        let mut session = selected;
        let moved_id = new_session_id.filter(|id| *id != session.id);
        let moved_path = new_source_path.filter(|path| *path != session.source_path);
        if let Some(path) = moved_path.clone() {
            session.source_path = path;
        }
        if let Some(id) = moved_id {
            session.id = id;
            self.open_session_on_host(host, session, false, cx);
        } else {
            self.selection.selected_session = Some(session.clone());
            if let Some(tx) = self.active_session_tx() {
                // Re-watch so the watcher's cursor starts at the rewound transcript's end.
                let _ = tx.send(ClientRequest::WatchSession {
                    session_id: session.id.clone(),
                    source_path: session.source_path.clone(),
                    agent: session.agent,
                    skip_initial_history: true,
                });
            }
            // The daemon already sends the rewound history; a moved chat is read again here.
            if moved_path.is_some()
                && let Some(tx) = self.active_session_tx()
            {
                let _ = tx.send(ClientRequest::ReadHistory {
                    session_id: session.id.clone(),
                    source_path: session.source_path.clone(),
                    agent: session.agent,
                    tail: Some(200),
                    before_offset: None,
                    max_bytes: Some(MAX_SESSION_CACHE_BYTES),
                    known_probe: None,
                });
            }
        }
        // After any switch above: opening a chat clears a pending restore.
        self.chat_state.pending_composer_restore = Some(restored_text);
        self.notice = Some("Rewound chat.".into());
        true
    }

    pub(crate) fn clear_active_session_view(&mut self, cx: &mut Context<Self>) {
        self.cancel_frequent_dwell();
        self.close_room();
        self.sidebar_state.pinned_smart_section = None;
        self.switch_session_draft(None, cx);
        self.chat_state.busy_dots = None;
        self.chat_state.busy_timer_key = None;
        self.chat_state.pending_harness_switch = None;
        self.voice.cancel();
        self.set_watched_session(None, cx);
        self.selection.selected_session = None;
        self.selection.selected_session_host = None;
        self.sidebar_state.rename = None;
        self.history.active_switch_token = None;
        self.history.messages = Vec::new();
        self.history.chat_cache.trim_inactive_to_tail(None);
        self.history.auto_backfill_pages = 0;
        self.history.pending_older_page_before = HashMap::new();
        self.chat_state.close_find();
        self.slash_picker_state.close();
        self.mention_picker_state.close();
        self.chat_state.clear_nav_focus();
        self.chat_state.message_action_menu_open = false;
        self.chat_state.message_action_index = 0;
        self.history.remote_search_hits.clear();
        self.history.remote_search_truncated = false;
        self.sync_terminal_active_scope();
        self.cleanup_unmounted_surface_state();
    }

    #[cfg(test)]
    pub(crate) fn select_session(&mut self, session: SessionSummary, cx: &mut Context<Self>) {
        let host = self.host_for_summary(&session);
        self.select_session_on_host(host, session, cx);
    }

    pub(crate) fn select_session_on_host(
        &mut self,
        host: String,
        session: SessionSummary,
        cx: &mut Context<Self>,
    ) {
        multibot_core::crash::record_breadcrumb(&format!(
            "session:switch:{}",
            session.agent.label()
        ));
        self.cancel_frequent_dwell();
        let next_key = canonical_session_key(&host, session.agent, &session.id);
        self.remember_departed_item(Some(&next_key));
        self.capture_smart_section_for_selection(&next_key, &session);
        let unread_visit = self.unread_visit_for(&next_key, &session);
        self.close_room();
        self.chat_state.draft_session = None;
        self.chat_state.draft_upload_task = None;
        self.chat_state.draft_options = SessionOptions::default();
        self.switch_session_draft(Some(next_key), cx);
        self.sidebar_state.pending_shell_dissolve = None;
        if self.selection.selected_session_host.as_deref() != Some(host.as_str())
            || self
                .selection
                .selected_session
                .as_ref()
                .is_none_or(|selected| selected.id != session.id || selected.agent != session.agent)
        {
            self.notice = None;
        }
        self.voice.cancel();
        if self
            .selection
            .selected_session_host
            .as_deref()
            .is_some_and(|h| h != host)
        {
            self.history.pending_switch_tokens.clear();
            self.chat_state.session_todos.clear();
        }
        self.history.auto_backfill_pages = 0;
        self.history.pending_older_page_before = HashMap::new();
        let opens_unread = matches!(unread_visit, UnreadVisit::Unread { .. });
        self.chat_state.scroll.open_visit(unread_visit);
        self.chat_state.scroll_handle = gpui_kit::ScrollHandle::default();
        self.chat_state.prepend_scroll_anchor = None;
        self.chat_state.reload_scroll_anchor = None;
        self.chat_state.live_activity_expanded = false;
        self.chat_state.newest_chord.reset();
        if session.agent == AgentKind::Shell && !session.archived {
            self.shell_host.prepare_selection(&host, &session.id);
        }
        self.chat_state.composer_menu_open = false;
        // Reset per-session transient Chat View overlays, active inline rename & stale pagination
        self.sidebar_state.rename = None;
        self.chat_state.close_find();
        self.slash_picker_state.close();
        self.mention_picker_state.close();
        self.chat_state.clear_nav_focus();
        self.chat_state.message_action_menu_open = false;
        self.chat_state.message_action_index = 0;

        let key = CacheKey::new(&host, session.agent, &session.id);

        self.history.chat_cache.trim_inactive_to_tail(Some(&key));

        // Frame-0 synchronous switch: Tier 1 memory (<1ms) -> Tier 2 bounded disk (<5ms)
        let (token, mem_hit) = self.history.chat_cache.switch_memory(key.clone());
        let cached = match mem_hit {
            Some(s) => Some(s.clone()),
            None => self.history.chat_cache.get_or_load(&key).cloned(),
        };
        let known_probe = cached.as_ref().and_then(|s| s.probe_sha256.clone());

        if let Some(snapshot) = cached {
            self.history.messages = self.preserve_local_messages(
                &canonical_session_key(&host, session.agent, &session.id),
                snapshot.messages,
            );
            if !snapshot.todos.is_empty() {
                self.chat_state
                    .session_todos
                    .insert(session.id.clone(), snapshot.todos);
            }
        } else {
            self.history.messages = self.preserve_local_messages(
                &canonical_session_key(&host, session.agent, &session.id),
                Vec::new(),
            );
        }
        self.chat_state
            .reconcile_local_reactions(&self.history.messages);
        if opens_unread && !self.history.messages.is_empty() {
            self.chat_state
                .scroll
                .history_loaded(&self.history.messages, true);
        }

        self.history.active_switch_token = Some(token.clone());
        self.history
            .pending_switch_tokens
            .insert(session.id.clone(), token);
        self.selection.selected_session_host = Some(host.clone());
        self.selection.selected_session = Some(session.clone());
        self.sync_terminal_active_scope();
        let known_sessions: HashSet<&str> = self
            .connection
            .sessions
            .iter()
            .chain(
                self.connection
                    .host_sessions
                    .iter()
                    .map(|(_, session)| session),
            )
            .chain(
                self.selection
                    .closed_sessions
                    .iter()
                    .map(|(_, session)| session),
            )
            .chain(self.selection.selected_session.iter())
            .map(|session| session.id.as_str())
            .collect();
        self.chat_state
            .session_todos
            .retain(|key, _| known_sessions.contains(key.as_str()));
        self.chat_state
            .todo_drawer_open
            .retain(|key, _| known_sessions.contains(key.as_str()));
        self.chat_state.session_todos.shrink_to_fit();
        self.chat_state.todo_drawer_open.shrink_to_fit();

        self.sync_busy_dots_timer(cx);
        let full_width = self
            .sidebar_state
            .workspace_store
            .session_meta
            .get(&canonical_session_key(&host, session.agent, &session.id))
            .is_some_and(|meta| meta.full_width);
        self.apply_session_full_width(full_width);
        self.focus.pending_focus_input = true;
        self.set_main_surface(MainSurface::Chat);
        self.close_palette();
        self.history.remote_search_hits.clear();
        self.history.remote_search_truncated = false;

        let lifecycle = self.sidebar_state.workspace_store.session_lifecycle(
            &self.session_key_for(&session),
            &session,
            now_unix_ms(),
        );
        let next_watched = (host.clone(), session.id.clone());
        let watching = self.active_session_tx().is_some()
            && lifecycle != multibot_core::workspaces::SessionLifecycle::Dissolved;
        if watching {
            self.set_watched_session(Some(next_watched.clone()), cx);
        } else if self.selection.watched_session.as_ref() != Some(&next_watched) {
            self.set_watched_session(None, cx);
        }

        if let Some(tx) = self.active_session_tx() {
            // Watch first, read second: the watcher's cursor then starts no later than the read,
            // so a line written between the two requests still reaches the client as an append.
            if lifecycle != multibot_core::workspaces::SessionLifecycle::Dissolved {
                let _ = tx.send(ClientRequest::WatchSession {
                    session_id: session.id.clone(),
                    source_path: session.source_path.clone(),
                    agent: session.agent,
                    // The `ReadHistory` right below sends the snapshot over the wire.
                    skip_initial_history: true,
                });
                let _ = tx.send(ClientRequest::ListCommands {
                    agent: session.agent,
                    cwd: session.cwd.clone(),
                });
            }
            let _ = tx.send(ClientRequest::ReadHistory {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent: session.agent,
                tail: Some(200),
                before_offset: None,
                max_bytes: Some(MAX_SESSION_CACHE_BYTES),
                known_probe,
            });
        }
        cx.notify();
    }

    /// Tracks the session this window watches and releases the previous one. The daemon is
    /// told to stop watching only when no other window still watches that session.
    fn set_watched_session(&mut self, next: Option<(String, String)>, cx: &mut Context<Self>) {
        if self.selection.watched_session == next {
            return;
        }
        if let Some(previous) = self.selection.watched_session.take() {
            let release = if cx.has_global::<SharedAppStore>() {
                cx.global_mut::<SharedAppStore>()
                    .release_watched_session(&previous)
            } else {
                true
            };
            if release && let Some(tx) = self.tx_for_host(&previous.0) {
                let _ = tx.send(ClientRequest::UnwatchSession {
                    session_id: Some(previous.1),
                });
            }
        }
        if let Some(key) = next {
            if cx.has_global::<SharedAppStore>() {
                cx.global_mut::<SharedAppStore>()
                    .hold_watched_session(key.clone());
            }
            self.selection.watched_session = Some(key);
        }
    }

    pub(crate) fn release_watched_session_on_close(&mut self, cx: &mut App) {
        let Some(previous) = self.selection.watched_session.take() else {
            return;
        };
        if !cx.has_global::<SharedAppStore>() {
            return;
        }
        let release = cx
            .global_mut::<SharedAppStore>()
            .release_watched_session(&previous);
        // The last window tears down the shared connection, so only send while another remains.
        if !release || cx.global::<SharedAppStore>().window_count <= 1 {
            return;
        }
        if let Some(tx) = self.tx_for_host(&previous.0) {
            let _ = tx.send(ClientRequest::UnwatchSession {
                session_id: Some(previous.1),
            });
        }
    }

    pub(crate) fn open_blank_draft_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_list_order(cx);
        let top = gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(0.0));
        self.sidebar_state.scroll_handle.set_offset(top);
        self.sidebar_state.rail_scroll_handle.set_offset(top);
        if self.chat_state.draft_session.is_some() {
            self.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        let agent = self
            .selection
            .selected_session
            .as_ref()
            .filter(|s| s.agent != AgentKind::Shell)
            .map(|s| s.agent)
            .unwrap_or(
                self.chat_state
                    .last_draft_agent
                    .unwrap_or(AgentKind::Antigravity),
            );
        let cwd = self
            .selection
            .selected_session
            .as_ref()
            .and_then(|s| s.cwd.clone())
            .filter(|cwd| !cwd.trim().is_empty() && cwd != ".");
        let host = self.active_session_host().to_string();
        // A draft started inside a real workspace is assigned to it on spawn.
        let workspace_id = {
            let active = self.sidebar_state.active_workspace_id.clone();
            (self
                .sidebar_state
                .workspace_store
                .is_real_workspace_id(&active)
                && !WorkspaceStore::is_smart_filter_scope(
                    &active,
                    self.sidebar_state.active_workspace_view,
                ))
            .then_some(active)
        };
        let return_session = self.selection.selected_session.clone();
        let previous_before_draft = self.sidebar_state.previous_session_key.clone();
        self.remember_departed_item(None);
        self.clear_active_session_view(cx);
        self.chat_state.pending_draft_content = None;
        self.selection.selected_session_host = Some(host.clone());
        self.set_main_surface(MainSurface::Chat);
        self.chat_state.draft_options = SessionOptions::default();
        self.chat_state.draft_session = Some(DraftSession {
            agent,
            windows_shell: LocalWindowsShell::default(),
            cwd,
            host,
            workspace_id,
            return_session,
            previous_before_draft,
            open_picker: None,
            pending_project_dir_host: None,
        });
        self.request_draft_commands();
        self.inputs.prompt_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn draft_project_directories(&self, host: &str) -> Vec<String> {
        let inputs = self.session_inputs();
        let mut directories = self.sidebar_state.workspace_store.workspace_directories(
            multibot_core::workspaces::ALL_WORKSPACES_ID,
            host,
            &inputs,
        );
        directories.retain(|cwd| cwd != ".");
        directories.sort_by_key(|cwd| {
            std::cmp::Reverse(
                inputs
                    .iter()
                    .filter(|input| input.host == host && input.summary.cwd.as_ref() == Some(cwd))
                    .map(|input| input.summary.updated_at_ms)
                    .max()
                    .unwrap_or_default(),
            )
        });
        directories
    }

    pub(crate) fn resolve_draft_cwd(&self, draft: &DraftSession) -> String {
        if let Some(cwd) = &draft.cwd {
            return cwd.clone();
        }
        let directories = self.draft_project_directories(&draft.host);
        let parents: Vec<_> = directories
            .iter()
            .filter_map(|cwd| Path::new(cwd).parent())
            .filter(|parent| !parent.as_os_str().is_empty())
            .collect();
        if let Some(parent) = parents.first()
            && parents.iter().all(|other| other == parent)
        {
            return parent.to_string_lossy().into_owned();
        }
        ".".into()
    }

    pub(crate) fn default_spawn_cwd(&self) -> String {
        self.selection
            .selected_session
            .as_ref()
            .and_then(|s| s.cwd.clone())
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| ".".to_string())
    }

    /// Starting directory for a new session on `host`: the selected chat's folder when it
    /// lives there, else that host's most recent project folder, never another host's path.
    pub(crate) fn default_spawn_cwd_for_host(&self, host: &str) -> String {
        if host == self.active_session_host() {
            return self.default_spawn_cwd();
        }
        self.draft_project_directories(host)
            .into_iter()
            .next()
            .unwrap_or_else(|| ".".to_string())
    }

    pub(crate) fn interrupt_active_session(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ref sess) = self.selection.selected_session else {
            return false;
        };
        let Some(tx) = self.active_session_tx().cloned() else {
            self.notice = Some("Connect to a host first.".to_string());
            cx.notify();
            return false;
        };
        let ok = tx
            .send(ClientRequest::InterruptSession {
                session_id: sess.id.clone(),
                agent: sess.agent,
            })
            .is_ok();
        if ok {
            let key = self.session_key_for(sess);
            let outbox_key =
                ChatOutbox::session_key(self.active_session_host(), sess.agent, &sess.id);
            if let Ok(mut shared) = self.outbox.shared_chat_outbox.lock() {
                shared.outbox.clear_dispatch(&outbox_key);
                self.outbox.chat_outbox = shared.outbox.clone();
            }
            self.finish_turn_without_reply(&key, "Stopped");
            self.sync_busy_dots_timer(cx);
        }
        cx.notify();
        ok
    }

    pub(crate) fn spawn_new_session(
        &mut self,
        agent: AgentKind,
        cwd: String,
        title: Option<String>,
        initial_prompt: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let host = self.active_session_host().to_string();
        self.spawn_new_session_on_host(&host, agent, cwd, title, initial_prompt, cx)
    }

    pub(crate) fn spawn_new_session_on_host(
        &mut self,
        host: &str,
        agent: AgentKind,
        cwd: String,
        title: Option<String>,
        initial_prompt: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tx) = self.tx_for_host(host).cloned() else {
            self.notice = Some("Connect to a host before starting a new session.".to_string());
            cx.notify();
            return false;
        };
        let options = if agent == AgentKind::Shell {
            self.shell_spawn_options(host)
        } else {
            self.spawn_composer_options(agent)
        };
        let ok = tx
            .send(ClientRequest::SpawnSession {
                agent,
                cwd,
                title,
                initial_prompt,
                options: options.clone(),
            })
            .is_ok();
        if ok {
            self.selection.pending_spawn_open = true;
            // A Shell has no composer, so nothing to carry over once it opens.
            self.chat_state.pending_spawn_options = options.filter(|_| agent != AgentKind::Shell);
            self.selection.pending_spawn_host = Some(host.to_string());
            self.selection.pending_spawn_workspace_id =
                self.pending_spawn_workspace_id_for_active_scope();
            self.notice = Some(format!("Starting new {} session...", agent.label()));
        }
        cx.notify();
        ok
    }

    /// Tells `This PC` which program to open. Servers always use their own login shell.
    fn shell_spawn_options(&self, host: &str) -> Option<SessionOptions> {
        host.eq_ignore_ascii_case("localhost").then(|| {
            let shell = self
                .chat_state
                .draft_session
                .as_ref()
                .filter(|draft| draft.agent == AgentKind::Shell)
                .map(|draft| draft.windows_shell)
                .unwrap_or_default();
            SessionOptions {
                model: Some(shell.id().into()),
                ..Default::default()
            }
        })
    }

    /// Opens a Shell draft as soon as its folder is known, since a terminal has no first
    /// prompt to wait for. Any other draft, or one that could not be sent, stays open.
    pub(crate) fn spawn_shell_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self
            .chat_state
            .draft_session
            .clone()
            .filter(|draft| draft.agent == AgentKind::Shell)
        else {
            return;
        };
        let cwd = draft.cwd.unwrap_or_else(|| "~".into());
        if !self.spawn_new_session_on_host(&draft.host, AgentKind::Shell, cwd, None, None, cx) {
            return;
        }
        // The draft's workspace wins over the live sidebar scope.
        self.selection.pending_spawn_workspace_id = draft.workspace_id;
        self.chat_state.draft_session = None;
        self.chat_state.draft_options = SessionOptions::default();
        self.chat_state.composer_menu_open = false;
        self.slash_picker_state.close();
    }

    /// Real workspace a freshly spawned session should join, if the sidebar is showing
    /// one (never a smart filter or the `General` catch-all).
    pub(crate) fn pending_spawn_workspace_id_for_active_scope(&self) -> Option<String> {
        let active = &self.sidebar_state.active_workspace_id;
        (self
            .sidebar_state
            .workspace_store
            .is_real_workspace_id(active)
            && !WorkspaceStore::is_smart_filter_scope(
                active,
                self.sidebar_state.active_workspace_view,
            ))
        .then(|| active.clone())
    }

    pub(crate) fn unarchive_session_on_host(
        &mut self,
        host: &str,
        session_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        self.reset_list_order(cx);
        let Some(tx) = self.tx_for_host(host) else {
            return false;
        };
        let ok = tx
            .send(ClientRequest::UnarchiveSession { session_id })
            .is_ok();
        cx.notify();
        ok
    }

    pub(crate) fn request_daemon_commands(&self, agent: AgentKind, cwd: Option<String>) {
        if let Some(tx) = self.active_session_tx() {
            let _ = tx.send(ClientRequest::ListCommands { agent, cwd });
        }
    }

    /// Loads the draft harness's slash commands and skills from the draft's host.
    pub(crate) fn request_draft_commands(&self) {
        if let Some(draft) = &self.chat_state.draft_session
            && draft.agent != AgentKind::Shell
        {
            self.request_daemon_commands(draft.agent, draft.cwd.clone());
        }
    }

    // =========================================================================
    // Workspace-Ordered Session Jumping & Cycling
    // =========================================================================

    pub(crate) fn active_ctrl_digit_order(&self) -> Vec<String> {
        let layout = self.sidebar_layout(now_unix_ms());
        layout.ctrl_digit_order
    }

    pub(crate) fn jump_session_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let order = self.active_ctrl_digit_order();
        if let Some(key) = order.get(index) {
            self.open_session_key_with_tracking(key, false, cx);
            self.sync_workspace_to_shared(cx);
        } else if order.is_empty()
            && let Some(session) = self.connection.sessions.get(index).cloned()
        {
            self.open_session_with_tracking(session, false, cx);
            self.sync_workspace_to_shared(cx);
        }
    }

    /// Drops the pending dwell timer, so a session passed through for a few seconds
    /// never reaches `Frequent`.
    pub(crate) fn cancel_frequent_dwell(&mut self) {
        self.sidebar_state.frequent_dwell_timer = None;
    }

    /// Arms the one-shot dwell timer for `session_key`: the visit lands in `Frequent`
    /// only if the user is still on it after `FREQUENT_DWELL_MS`. Call it after the
    /// session is open, because opening one cancels any earlier timer.
    pub(crate) fn schedule_frequent_dwell(
        &mut self,
        session_key: String,
        cx: &mut Context<Self>,
    ) {
        self.cancel_frequent_dwell();
        // Frequent navigation must not change the ranking it is traversing.
        if self.sidebar_state.active_workspace_view == WorkspaceView::Frequent {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(
            multibot_core::workspaces::FREQUENT_DWELL_MS as u64,
        ));
        self.sidebar_state.frequent_dwell_timer = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |view, cx| {
                view.sidebar_state.frequent_dwell_timer = None;
                // The user may have left, opened Frequent, or switched surfaces meanwhile.
                if view.main_surface != MainSurface::Chat
                    || view.sidebar_state.active_workspace_view == WorkspaceView::Frequent
                    || view.active_sidebar_item_key().as_deref() != Some(session_key.as_str())
                {
                    return;
                }
                view.sidebar_state
                    .workspace_store
                    .record_frequent_visit(&session_key, now_unix_ms());
                view.persist_workspace_store_if_enabled();
                view.sync_workspace_to_shared(cx);
            });
        }));
    }

    pub(crate) fn cycle_session(&mut self, delta: isize, cx: &mut Context<Self>) {
        let order = self.active_ctrl_digit_order();
        if order.is_empty() {
            return;
        }
        let active_key = self.active_sidebar_item_key();
        let current = active_key
            .as_deref()
            .and_then(|k| order.iter().position(|x| x == k));
        let next = current
            .map(|current| (current as isize + delta).rem_euclid(order.len() as isize) as usize)
            .unwrap_or(if delta < 0 { order.len() - 1 } else { 0 });
        let room = self
            .room_sidebar_item(&order[next])
            .map(|item| (item.host.clone(), item.summary.clone()));
        let is_room = room.is_some();
        if let Some((host, session)) = room.or_else(|| self.host_for_session_key(&order[next])) {
            let next_key = order[next].clone();
            self.inbox_state.step_index = None;
            self.inbox_state.step_order.clear();
            // Tracking a view changes MRU order; marking read also removes rows in unread-only mode.
            if is_room {
                self.open_room(host, session.id, cx);
            } else {
                self.select_session_on_host(host, session, cx);
            }
            // Cycling only passes through a session: rank it after the dwell, not on keypress.
            if active_key.as_deref() != Some(next_key.as_str())
                && self.sidebar_state.active_workspace_view != WorkspaceView::Frequent
            {
                self.schedule_frequent_dwell(next_key, cx);
            }
        }
    }

    pub(crate) fn open_extra_window(&self, cx: &mut App) {
        let bounds = Bounds::centered(None, size(px(1140.0), px(740.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("{} — Workspace", crate::window_title()).into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let rt = self.runtime.clone();
        let persist_to_disk = cx
            .try_global::<SharedAppStore>()
            .is_some_and(|s| s.persist_to_disk);
        let _ = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                let mut view = MultibotView::new(rt, window, cx);
                if persist_to_disk {
                    view.enable_disk_persistence();
                }
                view
            })
        });
    }

    pub(crate) fn agent_color(agent: AgentKind) -> gpui_kit::Hsla {
        match agent {
            AgentKind::Claude => crate::theme::by_look(0xD97757, 0xC2410C),
            AgentKind::Antigravity => crate::theme::by_look(0x60A5FA, 0x1D4ED8),
            AgentKind::Codex => crate::theme::by_look(0x34D399, 0x047857),
            AgentKind::Shell => crate::theme::by_look(0xE2E8F0, 0x475569),
            AgentKind::Pi => crate::theme::by_look(0xC084FC, 0x7E22CE),
            AgentKind::Cursor => crate::theme::by_look(0xFACC15, 0x854D0E),
        }
    }

    pub(crate) fn selected_inbox_session_key(&self) -> Option<String> {
        let keys = self.inbox_row_keys();
        keys.get(self.inbox_state.selected_index(&keys)).cloned()
    }

    pub(crate) fn target_triage_session_key(&self) -> Option<String> {
        if self.main_surface == MainSurface::Inbox {
            self.selected_inbox_session_key()
        } else {
            self.active_sidebar_item_key()
        }
    }

    /// Chats a triage action (Done, Hibernate, Dissolve, unread, move) applies to: the marked
    /// Inbox rows in on-screen order, else the single triage target.
    pub(crate) fn target_triage_session_keys(&self) -> Vec<String> {
        if self.main_surface == MainSurface::Inbox {
            let marked = self.marked_inbox_session_keys();
            if !marked.is_empty() {
                return marked;
            }
        }
        self.target_triage_session_key().into_iter().collect()
    }
}

#[cfg(test)]
mod redraw_tests {
    use super::*;

    #[test]
    fn sidebar_comparison_tracks_every_visible_indicator_not_context_ticks() {
        let before = SessionSummary::default();
        let mut tick = before.clone();
        tick.updated_at_ms += 1;
        tick.context_tokens = Some(42);
        tick.context_limit = Some(1000);
        assert!(session_sidebar_eq(&before, &tick));
        let changes: &[fn(&mut SessionSummary)] = &[
            |s| s.title = "New title".into(),
            |s| s.working = true,
            |s| s.subworkers.push(Default::default()),
            |s| s.archived = true,
            |s| s.waiting_for_permission = true,
            |s| s.blocked_reason = Some("Needs input".into()),
            |s| s.needs_attention = true,
            |s| s.escalation = Some(multibot_proto::EscalationSignal::Notify),
            |s| s.last_assistant_id = Some("reply".into()),
            |s| s.last_assistant_ms = Some(123),
            |s| s.repo_favicon_hash = Some("favicon".into()),
            |s| s.workspace = Some("Workspace".into()),
            |s| s.shell_attached = Some(true),
        ];
        for change in changes {
            let mut after = before.clone();
            change(&mut after);
            assert!(!session_sidebar_eq(&before, &after), "missed {after:?}");
        }
    }
}
