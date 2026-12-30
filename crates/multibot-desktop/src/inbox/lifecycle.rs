use super::*;

const DONE_NOTICE: &str = "Moved to Done · returns on reply or approval · Alt+Z undo";
const TRANSIENT_NOTICE_MS: u64 = 5_000;

fn chats(n: usize) -> String {
    if n == 1 {
        "1 chat".into()
    } else {
        format!("{n} chats")
    }
}

impl MultibotView {
    /// Shows `note` under the composer and in the Inbox, then clears it after a few
    /// seconds unless something else replaced it.
    pub(crate) fn show_transient_notice(&mut self, note: &str, cx: &mut Context<Self>) {
        self.notice = Some(note.to_string());
        let note = note.to_string();
        let timer = cx
            .background_executor()
            .timer(std::time::Duration::from_millis(TRANSIENT_NOTICE_MS));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |view, cx| {
                if view.notice.as_deref() == Some(note.as_str()) {
                    view.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_lifecycle_view(
        &mut self,
        lifecycle: SessionLifecycle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset_list_order(cx);
        self.wake_due_workspaces_now(cx);
        self.inbox_state.lifecycle_menu_open = false;
        self.table_modal_state.close();
        self.close_palette();
        self.sidebar_state.rename = None;
        self.sidebar_state.new_workspace_draft = None;
        self.inbox_state.rename = None;
        self.inbox_state.clear_marks();
        self.inbox_state.lifecycle = lifecycle;
        if matches!(
            lifecycle,
            SessionLifecycle::Done | SessionLifecycle::Dissolved
        ) {
            self.refresh_all_hosts();
        }
        self.inbox_state.selected_row = 0;
        self.set_main_surface(MainSurface::Inbox);
        self.focus_inbox(window, cx);
        cx.notify();
    }

    pub(crate) fn mark_done_or_inbox(&mut self, key: &str, cx: &mut Context<Self>) {
        self.reset_list_order(cx);
        if let Some(session) = self.find_session_by_key(key) {
            let advance = self.main_surface == MainSurface::Chat
                && self
                    .selection
                    .selected_session
                    .as_ref()
                    .is_some_and(|s| self.session_key_for(s) == key);
            let next = advance
                .then(|| self.sidebar_neighbor_after_removal(key, ReorderDirection::Down))
                .flatten();
            let store = &mut self.sidebar_state.workspace_store;
            match store.session_lifecycle(key, &session, now_unix_ms()) {
                SessionLifecycle::Done => {
                    if self.main_surface == MainSurface::Inbox
                        && self.inbox_state.lifecycle == SessionLifecycle::Done
                    {
                        self.reactivate_session_key(key, cx);
                    }
                    return;
                }
                SessionLifecycle::Active | SessionLifecycle::Hibernated => {
                    store.archive_to_waiting_session(key, now_unix_ms(), &session)
                }
                SessionLifecycle::Dissolved => {
                    return;
                }
            }
            if advance {
                if let Some((host, session)) = next.and_then(|key| self.host_for_session_key(&key))
                {
                    self.select_session_on_host(host, session, cx);
                } else {
                    self.clear_active_session_view(cx);
                }
            }
            self.show_transient_notice(DONE_NOTICE, cx);
            self.cleanup_unmounted_surface_state();
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
            cx.notify();
        }
    }

    /// Done (or Move to Inbox in the Done view) for every key; one key keeps the single-chat
    /// behavior and notice.
    pub(crate) fn mark_done_or_inbox_batch(&mut self, keys: &[String], cx: &mut Context<Self>) {
        match keys {
            [] => return,
            [key] => self.mark_done_or_inbox(key, cx),
            keys => {
                self.reset_list_order(cx);
                let in_done_view = self.main_surface == MainSurface::Inbox
                    && self.inbox_state.lifecycle == SessionLifecycle::Done;
                let (mut done, mut returned) = (0, 0);
                for key in keys {
                    let Some(session) = self.find_session_by_key(key) else {
                        continue;
                    };
                    let now = now_unix_ms();
                    let store = &mut self.sidebar_state.workspace_store;
                    match store.session_lifecycle(key, &session, now) {
                        SessionLifecycle::Active | SessionLifecycle::Hibernated => {
                            store.archive_to_waiting_session(key, now, &session);
                            done += 1;
                        }
                        SessionLifecycle::Done if in_done_view => {
                            if self.reactivate_session_key(key, cx) {
                                returned += 1;
                            }
                        }
                        SessionLifecycle::Done | SessionLifecycle::Dissolved => {}
                    }
                }
                if done > 0 {
                    self.show_transient_notice(&format!("Marked {} Done", chats(done)), cx);
                } else if returned > 0 {
                    self.show_transient_notice(&format!("Moved {} to Inbox", chats(returned)), cx);
                }
                self.cleanup_unmounted_surface_state();
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
            }
        }
        self.inbox_state.clear_marks();
        cx.notify();
    }

    /// Dissolves every key. A live shell among them needs a second `Ctrl+Shift+W` within a
    /// few seconds; the marks stay until then so that press acts on the same chats.
    pub(crate) fn dissolve_session_keys(&mut self, keys: &[String], cx: &mut Context<Self>) {
        match keys {
            [] => return,
            [key] => self.dissolve_session_key(key, cx),
            keys => {
                let live_shell = keys.iter().any(|key| {
                    self.find_session_by_key(key).is_some_and(|session| {
                        session.agent == multibot_proto::AgentKind::Shell && !session.archived
                    })
                });
                if live_shell
                    && !self
                        .sidebar_state
                        .confirm_shell_dissolve(&keys.join("\n"), std::time::Instant::now())
                {
                    self.notice = Some(format!(
                        "Press Ctrl+Shift+W again to kill {} selected sessions (includes live shell).",
                        keys.len()
                    ));
                    cx.notify();
                    return;
                }
                for key in keys {
                    self.dissolve_session_key_confirmed(key, cx);
                }
                let dissolved = keys
                    .iter()
                    .filter(|key| {
                        self.find_session_by_key(key).is_some_and(|session| {
                            self.sidebar_state.workspace_store.session_lifecycle(
                                key,
                                &session,
                                now_unix_ms(),
                            ) == SessionLifecycle::Dissolved
                        })
                    })
                    .count();
                if dissolved > 0 {
                    self.show_transient_notice(&format!("Dissolved {}", chats(dissolved)), cx);
                }
            }
        }
        if self.sidebar_state.pending_shell_dissolve.is_none() {
            self.inbox_state.clear_marks();
        }
    }

    /// Unread toggle for every key: any read chat makes them all unread, else all read.
    pub(crate) fn toggle_unread_batch(&mut self, keys: &[String], cx: &mut Context<Self>) {
        let sessions: Vec<_> = keys
            .iter()
            .filter_map(|key| self.find_session_by_key(key).map(|s| (key, s)))
            .collect();
        if sessions.is_empty() {
            return;
        }
        let store = &mut self.sidebar_state.workspace_store;
        let mark_unread = sessions
            .iter()
            .any(|(key, session)| !store.is_session_unread(key, session));
        for (key, session) in &sessions {
            if mark_unread {
                store.mark_session_unread(key);
            } else {
                store.mark_session_read(key, session);
            }
        }
        self.inbox_state.clear_marks();
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        if !mark_unread {
            for (key, _) in &sessions {
                crate::system_notifications::dismiss_for_session(key, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn workspace_live_session_keys(&self, id: &str) -> Vec<String> {
        let store = &self.sidebar_state.workspace_store;
        self.session_inputs()
            .into_iter()
            .filter(|input| {
                store.effective_workspace_id(&input.key) == id
                    && store.session_lifecycle(&input.key, input.summary, now_unix_ms())
                        != SessionLifecycle::Dissolved
            })
            .map(|input| input.key)
            .collect()
    }

    pub(crate) fn dissolve_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        if self
            .sidebar_state
            .workspace_store
            .workspace_by_id(id)
            .is_none()
        {
            return;
        }
        let session_keys: Vec<_> = self
            .session_inputs()
            .into_iter()
            .filter(|input| {
                self.sidebar_state
                    .workspace_store
                    .effective_workspace_id(&input.key)
                    == id
            })
            .map(|input| input.key)
            .collect();
        let keys = self.workspace_live_session_keys(id);
        if keys.iter().any(|key| {
            self.host_for_session_key(key)
                .and_then(|(host, _)| self.tx_for_host(&host))
                .is_none_or(|tx| tx.is_closed())
        }) {
            self.notice =
                Some("Reconnect workspace servers before dissolving their live agents.".into());
            cx.notify();
            return;
        }
        for key in &keys {
            // The workspace dialog already confirmed stopping all its agents, including shells.
            self.dissolve_session_key_confirmed(key, cx);
            if self.find_session_by_key(key).is_none_or(|session| {
                self.sidebar_state
                    .workspace_store
                    .session_lifecycle(key, &session, now_unix_ms())
                    != SessionLifecycle::Dissolved
            }) {
                self.notice = Some(
                    "Could not stop every agent. Reconnect and dissolve the workspace again."
                        .into(),
                );
                cx.notify();
                return;
            }
        }
        if self
            .sidebar_state
            .workspace_store
            .dissolve_workspace(id, &session_keys, now_unix_ms())
            .is_ok()
        {
            self.sidebar_state.active_workspace_id =
                self.sidebar_state.workspace_store.default_workspace_id();
            self.sidebar_state.rename = None;
            self.cleanup_unmounted_surface_state();
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
        }
        cx.notify();
    }

    pub(crate) fn dissolve_session_key(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(session) = self.find_session_by_key(key)
            && session.agent == multibot_proto::AgentKind::Shell
            && !session.archived
            && !self
                .sidebar_state
                .confirm_shell_dissolve(key, std::time::Instant::now())
        {
            let title = self
                .sidebar_state
                .workspace_store
                .effective_title(key, &session.title);
            self.notice = Some(format!(
                "Press Ctrl+Shift+W again to kill live server shell \"{title}\"."
            ));
            cx.notify();
            return;
        }
        self.sidebar_state.pending_shell_dissolve = None;
        self.dissolve_session_key_confirmed(key, cx);
    }

    pub(crate) fn dissolve_session_key_confirmed(&mut self, key: &str, cx: &mut Context<Self>) {
        self.sidebar_state.pending_shell_dissolve = None;
        let Some((host, session)) = self.host_for_session_key(key) else {
            return;
        };
        if self
            .sidebar_state
            .workspace_store
            .session_lifecycle(key, &session, now_unix_ms())
            == SessionLifecycle::Dissolved
            && session.agent != multibot_proto::AgentKind::Shell
        {
            return;
        }
        let Some(tx) = self.tx_for_host(&host).cloned() else {
            return;
        };
        if session.agent == multibot_proto::AgentKind::Shell {
            self.shell_host.close_session(&host, &session.id);
        }
        if tx
            .send(multibot_proto::ClientRequest::ArchiveSession {
                session_id: session.id.clone(),
                agent: session.agent,
                source_path: session.source_path.clone(),
                kill_process: true,
            })
            .is_err()
        {
            return;
        }
        // `key` may be a bare session id, while terminals are kept under the full key.
        let terminal_scope =
            multibot_core::workspaces::canonical_session_key(&host, session.agent, &session.id);
        self.terminal.close_scope(&terminal_scope);
        let outbox_key =
            multibot_core::outbox::ChatOutbox::session_key(&host, session.agent, &session.id);
        if let Ok(mut shared) = self.outbox.shared_chat_outbox.lock() {
            shared.outbox.clear_dispatch(&outbox_key);
            self.outbox.chat_outbox = shared.outbox.clone();
        }
        self.finish_turn_without_reply(key, "Stopped");
        let next = self.sidebar_neighbor_after_removal(key, ReorderDirection::Up);
        self.notice = None;
        self.selection
            .closed_sessions
            .push((host.clone(), session.clone()));
        self.sidebar_state
            .workspace_store
            .dissolve_session(key, now_unix_ms());
        self.set_session_archived_local(&host, &session, true);
        if self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| self.session_key_for(s) == key)
        {
            if let Some((host, next)) = next.and_then(|key| self.host_for_session_key(&key)) {
                self.select_session_on_host(host, next, cx);
            } else {
                self.clear_active_session_view(cx);
            }
        }
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_sessions_to_shared(cx);
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    fn set_session_archived_local(
        &mut self,
        host: &str,
        session: &multibot_proto::SessionSummary,
        archived: bool,
    ) {
        for (h, s) in &mut self.connection.host_sessions {
            if h == host && s.id == session.id && s.agent == session.agent {
                s.archived = archived;
                s.archive_kill_process = archived;
                if archived && s.agent == multibot_proto::AgentKind::Shell {
                    s.shell_attached = None;
                }
                s.working = false;
            }
        }
        if self.connection.host_statuses.is_empty() {
            for s in &mut self.connection.sessions {
                if s.id == session.id && s.agent == session.agent {
                    s.archived = archived;
                    s.archive_kill_process = archived;
                    if archived && s.agent == multibot_proto::AgentKind::Shell {
                        s.shell_attached = None;
                    }
                    s.working = false;
                }
            }
        } else {
            self.connection.sessions = self
                .connection
                .host_sessions
                .iter()
                .map(|(_, s)| s.clone())
                .collect();
        }
        let is_archived_target = self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| s.id == session.id && s.agent == session.agent)
            && self.active_session_host() == host;
        if is_archived_target
            && let Some(s) = &mut self.selection.selected_session
        {
            s.archived = archived;
            s.archive_kill_process = archived;
            if archived && s.agent == multibot_proto::AgentKind::Shell {
                s.shell_attached = None;
            }
            s.working = false;
        }
    }

    pub(crate) fn reactivate_session_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        self.reset_list_order(cx);
        let Some((host, session)) = self.host_for_session_key(key) else {
            return false;
        };
        if session.archived
            || self
                .sidebar_state
                .workspace_store
                .session_lifecycle(key, &session, now_unix_ms())
                == SessionLifecycle::Dissolved
        {
            if !self.unarchive_session_on_host(&host, session.id.clone(), cx) {
                return false;
            }
            self.set_session_archived_local(&host, &session, false);
        }
        let workspace_id = self
            .sidebar_state
            .workspace_store
            .effective_workspace_id(key);
        let _ = self
            .sidebar_state
            .workspace_store
            .restore_workspace(&workspace_id);
        self.sidebar_state
            .workspace_store
            .wake_workspace(&workspace_id);
        self.sidebar_state.workspace_store.move_to_inbox(key);
        self.sidebar_state
            .workspace_store
            .record_session_input(key, now_unix_ms());
        self.selection
            .closed_sessions
            .retain(|(h, s)| h != &host || s.id != session.id || s.agent != session.agent);
        self.persist_workspace_store_if_enabled();
        self.sync_sessions_to_shared(cx);
        self.sync_workspace_to_shared(cx);
        cx.notify();
        true
    }

    pub(crate) fn reactivate_last_dissolved(&mut self, cx: &mut Context<Self>) {
        let key = self
            .selection
            .closed_sessions
            .iter()
            .rev()
            .find_map(|(h, s)| {
                let key = multibot_core::workspaces::canonical_session_key(h, s.agent, &s.id);
                self.find_session_by_key(&key)
                    .filter(|s| {
                        self.sidebar_state
                            .workspace_store
                            .session_lifecycle(&key, s, now_unix_ms())
                            == SessionLifecycle::Dissolved
                    })
                    .map(|_| key)
            })
            .or_else(|| {
                self.session_inputs()
                    .into_iter()
                    .filter(|input| {
                        self.sidebar_state.workspace_store.session_lifecycle(
                            &input.key,
                            input.summary,
                            now_unix_ms(),
                        ) == SessionLifecycle::Dissolved
                    })
                    .max_by_key(|input| {
                        self.sidebar_state
                            .workspace_store
                            .session_meta
                            .get(&input.key)
                            .and_then(|m| m.dissolved_at_ms)
                            .unwrap_or(input.summary.updated_at_ms)
                    })
                    .map(|input| input.key.clone())
            });
        if let Some(key) = key
            && self.reactivate_session_key(&key, cx)
            && let Some((host, session)) = self.host_for_session_key(&key)
        {
            self.open_session_on_host(host, session, false, cx);
        }
    }

    pub(crate) fn handle_lifecycle_keydown(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = ev.keystroke.key.to_ascii_lowercase();
        let m = ev.keystroke.modifiers;
        if m.alt && m.shift && !m.control && !m.platform {
            let Some(lifecycle) =
                SessionLifecycle::go_key(&key).filter(|v| *v != SessionLifecycle::Active)
            else {
                return false;
            };
            self.open_lifecycle_view(lifecycle, window, cx);
        } else if self.active_modal != ActiveModal::None || self.table_modal_state.is_open() {
            return false;
        } else if m.alt && !m.shift && !m.control && !m.platform && key == "i" {
            self.open_inbox_first_split(window, cx);
        } else if (m.alt && !m.control && !m.shift && !m.platform && key == "e")
            || (m.control && m.shift && !m.alt && key == "e")
        {
            let keys = self.target_triage_session_keys();
            self.mark_done_or_inbox_batch(&keys, cx);
        } else if ((m.alt && !m.control) || (m.control && !m.alt))
            && !m.shift
            && !m.platform
            && key == "h"
        {
            if let Some(target) =
                crate::palette::ReminderTarget::sessions(self.target_triage_session_keys())
            {
                self.open_reminder_picker(target, window, cx);
            }
        } else if m.alt && !m.control && !m.shift && !m.platform && key == "z" {
            if let Some(key) = self.sidebar_state.workspace_store.undo_last_waiting() {
                self.reactivate_session_key(&key, cx);
            }
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
            cx.notify();
        } else if m.control && m.shift && !m.alt && !m.platform && key == "w" {
            let keys = self.target_triage_session_keys();
            self.dissolve_session_keys(&keys, cx);
        } else if m.control && m.shift && !m.alt && !m.platform && key == "t" {
            self.reactivate_last_dissolved(cx);
        } else {
            return false;
        }
        cx.stop_propagation();
        window.prevent_default();
        true
    }
}
