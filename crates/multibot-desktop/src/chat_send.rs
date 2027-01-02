use super::*;
use crate::app::parse_outbox_session_key;
use multibot_core::outbox::ChatOutbox;

/// Most server-queued rows the tray keeps per session, matching the daemon's own cap.
const MAX_QUEUED_TRAY_ROWS: usize = 20;
/// Row text for a server-queued prompt whose text the desktop does not know.
const NEUTRAL_QUEUED_LABEL: &str = "Queued message";

impl MultibotView {
    /// Records an asynchronous daemon send failure (wired in M6).
    pub(crate) fn record_send_failure(
        &mut self,
        msg_id: String,
        text: String,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        let keys: HashSet<_> = self
            .chat_state
            .awaiting_reply_sessions
            .iter()
            .filter(|(_, turn)| turn.message_id == msg_id)
            .map(|(key, _)| key.clone())
            .chain(
                self.history
                    .pending_sent_messages
                    .iter()
                    .filter(|(_, pending)| pending.iter().any(|sent| sent.message.id == msg_id))
                    .map(|(key, _)| key.clone()),
            )
            .collect();
        if let Ok(mut shared) = self.outbox.shared_chat_outbox.lock() {
            let dispatch_keys: Vec<_> = shared
                .outbox
                .dispatching
                .keys()
                .filter(|key| {
                    parse_outbox_session_key(key).is_some_and(|(host, agent, sid)| {
                        keys.contains(&canonical_session_key(host, agent, sid))
                    })
                })
                .cloned()
                .collect();
            for key in dispatch_keys {
                shared.outbox.clear_dispatch(&key);
            }
            self.outbox.chat_outbox = shared.outbox.clone();
        }
        for key in keys {
            self.finish_turn_without_reply(&key, &reason);
        }
        self.history.pending_sent_messages.retain(|_, pending| {
            pending.retain(|sent| sent.message.id != msg_id);
            !pending.is_empty()
        });
        self.chat_state.failed_sends.insert(
            msg_id.clone(),
            FailedSend {
                message_id: msg_id,
                text,
                reason,
                skipped: None,
            },
        );
        self.sync_busy_dots_timer(cx);
        cx.notify();
    }

    pub(crate) fn retry_failed_send(&mut self, msg_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(failed) = self.chat_state.failed_sends.get(msg_id).cloned() else {
            return false;
        };
        let Some(session) = self.selection.selected_session.clone() else {
            return false;
        };
        let key = self.session_key_for(&session);
        if (session.archived
            || self
                .sidebar_state
                .workspace_store
                .session_lifecycle(&key, &session, now_unix_ms())
                == multibot_core::workspaces::SessionLifecycle::Dissolved)
            && !self.reactivate_session_key(&key, cx)
        {
            return false;
        }
        self.chat_state.failed_sends.remove(msg_id);
        self.history.messages.retain(|m| m.id != msg_id);
        let host = self.active_session_host().to_string();
        self.send_or_queue_prompt_on_host(&host, &session, msg_id.into(), failed.text);
        let sent = !self.chat_state.failed_sends.contains_key(msg_id);
        if sent {
            self.sidebar_state
                .workspace_store
                .record_session_input(&key, now_unix_ms());
            self.persist_workspace_store_if_enabled();
            self.reset_list_order(cx);
            self.sync_workspace_to_shared(cx);
        }
        cx.notify();
        sent
    }

    pub(super) fn dispatch_text_prompt(
        &mut self,
        text: String,
        quoted_message_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.selection.selected_session.clone() else {
            self.notice = Some("Select a session first.".into());
            cx.notify();
            return;
        };
        let host = self.active_session_host().to_string();
        self.dispatch_text_prompt_for_session(&host, session, text, quoted_message_id, false, cx);
    }

    pub(crate) fn dispatch_text_prompt_for_session(
        &mut self,
        host: &str,
        session: SessionSummary,
        text: String,
        quoted_message_id: Option<String>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let key = canonical_session_key(host, session.agent, &session.id);
        if (session.archived
            || self
                .sidebar_state
                .workspace_store
                .session_lifecycle(&key, &session, now_unix_ms())
                == multibot_core::workspaces::SessionLifecycle::Dissolved)
            && !self.reactivate_session_key(&key, cx)
        {
            return;
        }
        self.clear_stopped_notice(&key);
        let msg_id = self.next_local_message_id();
        self.sidebar_state
            .workspace_store
            .record_session_input(&key, now_unix_ms());
        self.persist_workspace_store_if_enabled();
        self.reset_list_order(cx);
        self.sync_workspace_to_shared(cx);
        if force {
            let options = self
                .chat_state
                .composer_options
                .get(&key)
                .filter(|options| !options.is_default())
                .cloned();
            let outbox_key = ChatOutbox::session_key(host, session.agent, &session.id);
            let backlog = self
                .outbox
                .shared_chat_outbox
                .lock()
                .ok()
                .is_some_and(|shared| {
                    shared.outbox.count_for_session(&outbox_key) > 0
                        || shared.outbox.dispatching.contains_key(&outbox_key)
                })
                || self
                    .chat_state
                    .queued_prompts
                    .get(&key)
                    .is_some_and(|rows| !rows.is_empty());
            let request = if backlog || self.is_session_turn_busy(&key, &session, host) {
                ClientRequest::SteerSession {
                    session_id: session.id.clone(),
                    agent: session.agent,
                    cwd: session.cwd.clone(),
                    text: text.clone(),
                    options,
                }
            } else {
                ClientRequest::SendPrompt {
                    client_request_id: None,
                    session_id: session.id.clone(),
                    agent: session.agent,
                    cwd: session.cwd.clone(),
                    text: text.clone(),
                    options,
                }
            };
            let sent = self
                .tx_for_host(host)
                .is_some_and(|tx| tx.send(request).is_ok());
            self.record_pending_sent_message(host, &session, msg_id.clone(), text.clone());
            if !sent {
                self.notice = Some("Could not force send: not connected".into());
                self.record_send_failure(
                    msg_id.clone(),
                    text.clone(),
                    "Not connected".into(),
                    cx,
                );
            }
        } else {
            self.send_or_queue_prompt_on_host(host, &session, msg_id.clone(), text.clone());
        }
        // On another host `localhost` would mean that host, so a local chat goes by the name this
        // computer has there.
        let sender_host = if host == "localhost" {
            multibot_proto::local_machine_name()
        } else {
            host.to_string()
        };
        // Mentions go out after the active chat's own prompt, so its user turn clears the
        // stale automated depth before the daemon opens a fresh depth-1 chain for each one.
        let targets = self.mention_targets();
        let mut delivered = HashSet::new();
        for mention in crate::mention_picker::occurrences(&text, &targets) {
            if text[..mention.range.start]
                .rsplit('\n')
                .next()
                .is_some_and(|line| line.trim_start().starts_with('>'))
            {
                continue;
            }
            if let Some(target) = mention.target
                && target.session_key != key
                && let Some((target_host, _)) = self.host_for_session_key(&target.session_key)
                && delivered.insert(target.session_key.clone())
                && let Some(tx) = self.tx_for_host(&target_host)
            {
                let result = tx.send(ClientRequest::SendCrossSession {
                    from_session_id: if target_host == host {
                        session.id.clone()
                    } else {
                        format!("{sender_host}:{}", session.id)
                    },
                    target_session_id: target.session_id,
                    text: text.clone(),
                });
                if result.is_err() {
                    self.notice = Some(format!(
                        "Could not deliver to {}: connection closed",
                        target.name
                    ));
                }
            }
        }
        if let Some(sent) = self
            .history
            .pending_sent_messages
            .get_mut(&key)
            .and_then(|pending| pending.iter_mut().find(|p| p.message.id == msg_id))
        {
            sent.message.quoted_message_id = quoted_message_id.clone();
        }
        if let Some(message) = self.history.messages.iter_mut().find(|m| m.id == msg_id) {
            message.quoted_message_id = quoted_message_id;
        }
        self.sync_busy_dots_timer(cx);
        cx.notify();
    }

    fn queued_prompt_session_key(&self, session_id: &str) -> Option<String> {
        let session = self
            .selection
            .selected_session
            .as_ref()
            .filter(|s| s.id == session_id)
            .or_else(|| {
                self.connection
                    .host_sessions
                    .iter()
                    .find(|(h, s)| h == self.active_session_host() && s.id == session_id)
                    .map(|(_, s)| s)
            })
            .or_else(|| self.connection.sessions.iter().find(|s| s.id == session_id))?;
        Some(self.session_key_for(session))
    }

    /// Replaces the tray's server rows for `session_id` with the daemon's own queue. An empty
    /// list clears every row, including ones left behind by a missed `sent` or `cancelled`.
    pub(crate) fn apply_queue_snapshot(
        &mut self,
        host: &str,
        session_id: &str,
        items: Vec<multibot_proto::QueuedPromptSummary>,
    ) {
        self.chat_state
            .queue_snapshot_hosts
            .insert(host.to_string());
        let Some(key) = self.queued_prompt_session_key(session_id) else {
            return;
        };
        let rows: Vec<QueuedTrayRow> = items
            .into_iter()
            .filter(|item| {
                !self
                    .chat_state
                    .pruned_queued_ids
                    .contains(&(key.clone(), item.message_id.clone()))
                    && !self
                        .chat_state
                        .forcing_prompts
                        .get(&key)
                        .is_some_and(|ids| ids.contains_key(&item.message_id))
            })
            .take(MAX_QUEUED_TRAY_ROWS)
            .map(|item| {
                let preview = item.preview.trim();
                let preview = if preview.is_empty() {
                    NEUTRAL_QUEUED_LABEL.to_string()
                } else {
                    preview.to_string()
                };
                let full_text = item
                    .text
                    .map(|text| multibot_proto::strip_voice_transcript_fyi(&text).to_string())
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| preview.clone());
                QueuedTrayRow {
                    message_id: item.message_id,
                    preview,
                    full_text,
                }
            })
            .collect();
        if rows.is_empty() {
            self.chat_state.queued_prompts.remove(&key);
        } else {
            self.chat_state.queued_prompts.insert(key.clone(), rows);
        }
        self.clear_answered_queued_prompts(session_id);
        self.refresh_queued_message_visibility(&key);
    }

    pub(crate) fn is_server_queued_message(&self, key: &str, message: &ChatMessage) -> bool {
        self.chat_state.queued_prompts.get(key).is_some_and(|rows| {
            let preview = multibot_proto::queued_prompt_preview(&message.text);
            rows.iter().any(|row| {
                row.message_id == message.id
                    || (!preview.is_empty()
                        && row.preview.as_str() != NEUTRAL_QUEUED_LABEL
                        && multibot_proto::queued_prompt_preview(&row.preview) == preview)
            })
        })
    }

    fn refresh_queued_message_visibility(&mut self, key: &str) {
        if !self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| self.session_key_for(s) == key)
        {
            return;
        }
        let pending_ids: HashSet<_> = self
            .history
            .pending_sent_messages
            .get(key)
            .into_iter()
            .flatten()
            .map(|p| p.message.id.clone())
            .collect();
        let confirmed = self
            .history
            .messages
            .iter()
            .filter(|m| !pending_ids.contains(&m.id))
            .cloned()
            .collect();
        self.history.messages = self.preserve_local_messages(key, confirmed);
    }

    /// Previews of user messages the server already echoed into the open transcript of `key`.
    /// Local sends still waiting for their echo are left out. With `answered_only`, a message
    /// counts only once an assistant reply follows it.
    fn transcript_user_previews(&self, key: &str, answered_only: bool) -> HashSet<String> {
        let is_open = self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|session| self.session_key_for(session) == key);
        if !is_open {
            return HashSet::new();
        }
        let local_ids: HashSet<&str> = self
            .history
            .pending_sent_messages
            .get(key)
            .into_iter()
            .flatten()
            .map(|sent| sent.message.id.as_str())
            .collect();
        let messages = &self.history.messages;
        let last_reply = messages
            .iter()
            .rposition(|m| m.role == MessageRole::Assistant);
        messages
            .iter()
            .enumerate()
            .filter(|(index, m)| {
                m.role == MessageRole::User
                    && !local_ids.contains(m.id.as_str())
                    && !self.chat_state.failed_sends.contains_key(&m.id)
                    && (!answered_only || last_reply.is_some_and(|reply| reply > *index))
            })
            .map(|(_, m)| multibot_proto::queued_prompt_preview(&m.text))
            .filter(|preview| !preview.is_empty())
            .collect()
    }

    /// Mirrors the daemon's server-side prompt queue into the queued messages tray.
    ///
    /// Rows show the daemon's `preview` of the real prompt. Older daemons send none, so the
    /// newest prompt this window sent to the session, and the server has not echoed yet, stands
    /// in, then a neutral label. An already answered prompt is never shown as queued.
    pub(crate) fn track_queued_prompt(
        &mut self,
        session_id: &str,
        message_id: &str,
        status: &str,
        preview: Option<&str>,
    ) {
        let Some(key) = self.queued_prompt_session_key(session_id) else {
            return;
        };
        if status == "forcing" {
            let preview = preview
                .map(str::to_string)
                .or_else(|| {
                    self.chat_state
                        .queued_prompts
                        .get(&key)?
                        .iter()
                        .find(|row| row.message_id.as_str() == message_id)
                        .map(|row| row.preview.clone())
                })
                .or_else(|| {
                    self.chat_state
                        .forcing_prompts
                        .get(&key)?
                        .get(message_id)
                        .cloned()
                })
                .unwrap_or_else(|| NEUTRAL_QUEUED_LABEL.to_string());
            self.chat_state
                .forcing_prompts
                .entry(key.clone())
                .or_default()
                .insert(message_id.into(), preview);
            self.remove_queued_prompt_rows(&key, |row| row.message_id == message_id);
            self.refresh_queued_message_visibility(&key);
            return;
        }
        if status == "queued"
            && (self
                .chat_state
                .pruned_queued_ids
                .contains(&(key.clone(), message_id.into()))
                || self
                    .chat_state
                    .forcing_prompts
                    .get(&key)
                    .is_some_and(|ids| ids.contains_key(message_id)))
        {
            return;
        }
        if status == "queued" {
            let preview = preview.map(str::trim).filter(|p| !p.is_empty());
            let echoed = if preview.is_none() {
                self.transcript_user_previews(&key, false)
            } else {
                HashSet::new()
            };
            let queue = self
                .chat_state
                .queued_prompts
                .entry(key.clone())
                .or_default();
            if let Some(row) = queue
                .iter_mut()
                .find(|row| row.message_id.as_str() == message_id)
            {
                if let Some(preview) = preview {
                    if row.full_text == row.preview {
                        row.full_text = preview.to_string();
                    }
                    row.preview = preview.to_string();
                }
                self.refresh_queued_message_visibility(&key);
                return;
            }
            if queue.len() >= MAX_QUEUED_TRAY_ROWS {
                return;
            }
            let preview = preview.map(str::to_string).unwrap_or_else(|| {
                self.history
                    .pending_sent_messages
                    .get(&key)
                    .and_then(|pending| {
                        pending
                            .iter()
                            .rev()
                            .map(|sent| multibot_proto::queued_prompt_preview(&sent.message.text))
                            .find(|text| {
                                !text.is_empty()
                                    && !echoed.contains(text)
                                    && !queue.iter().any(|row| &row.preview == text)
                            })
                    })
                    .unwrap_or_else(|| NEUTRAL_QUEUED_LABEL.to_string())
            });
            queue.push(QueuedTrayRow {
                message_id: message_id.to_string(),
                preview: preview.clone(),
                full_text: preview,
            });
        } else if matches!(status, "sent" | "cancelled" | "failed" | "not_found") {
            self.chat_state
                .pruned_queued_ids
                .insert((key.clone(), message_id.into()));
            let forced = self
                .chat_state
                .forcing_prompts
                .get_mut(&key)
                .is_some_and(|ids| ids.remove(message_id).is_some());
            if self
                .chat_state
                .forcing_prompts
                .get(&key)
                .is_some_and(HashMap::is_empty)
            {
                self.chat_state.forcing_prompts.remove(&key);
            }
            if forced && matches!(status, "failed" | "not_found" | "cancelled") {
                let mut failed = None;
                if let Some(pending) = self.history.pending_sent_messages.get_mut(&key) {
                    pending.retain(|sent| {
                        if sent.message.id == message_id {
                            failed = Some(sent.message.text.clone());
                            false
                        } else {
                            true
                        }
                    });
                }
                if self
                    .history
                    .pending_sent_messages
                    .get(&key)
                    .is_some_and(Vec::is_empty)
                {
                    self.history.pending_sent_messages.remove(&key);
                }
                if self
                    .chat_state
                    .awaiting_reply_sessions
                    .get(&key)
                    .is_some_and(|turn| turn.message_id == message_id)
                {
                    self.finish_turn_without_reply(
                        &key,
                        "Could not force send the queued message.",
                    );
                }
                if let Some(text) = failed {
                    self.chat_state.failed_sends.insert(
                        message_id.into(),
                        FailedSend {
                            message_id: message_id.into(),
                            text,
                            reason: "Could not force send the queued message.".into(),
                            skipped: None,
                        },
                    );
                }
            }
            if status == "cancelled" {
                let preview = self
                    .chat_state
                    .queued_prompts
                    .get(&key)
                    .and_then(|rows| rows.iter().find(|row| row.message_id == message_id))
                    .map(|row| multibot_proto::queued_prompt_preview(&row.preview));
                let turn_id = self
                    .chat_state
                    .awaiting_reply_sessions
                    .get(&key)
                    .map(|turn| turn.message_id.clone());
                let mut cancelled_turn = false;
                if let Some(pending) = self.history.pending_sent_messages.get_mut(&key) {
                    pending.retain(|p| {
                        let cancelled = p.message.id == message_id
                            || preview.as_ref().is_some_and(|preview| {
                                preview != NEUTRAL_QUEUED_LABEL
                                    && *preview
                                        == multibot_proto::queued_prompt_preview(&p.message.text)
                            });
                        cancelled_turn |= cancelled && turn_id.as_ref() == Some(&p.message.id);
                        !cancelled
                    });
                }
                if cancelled_turn {
                    self.finish_turn_without_reply(&key, "Cancelled prompt.");
                }
            }
            self.remove_queued_prompt_rows(&key, |row| row.message_id == message_id);
        }
        self.refresh_queued_message_visibility(&key);
    }

    /// Reconcile fresh server history before local pending bubbles are merged into it.
    pub(crate) fn clear_echoed_queued_prompts(
        &mut self,
        session_id: &str,
        messages: &[ChatMessage],
    ) -> bool {
        let Some(key) = self.queued_prompt_session_key(session_id) else {
            return false;
        };
        let delivered = self.delivered_queued_ids(&key, &messages.iter().collect::<Vec<_>>());
        self.prune_delivered_queue_rows(session_id, &key, delivered)
    }

    pub(crate) fn clear_answered_queued_prompts(&mut self, session_id: &str) -> bool {
        let Some(session) = self
            .selection
            .selected_session
            .as_ref()
            .filter(|s| s.id == session_id)
        else {
            return false;
        };
        let key = self.session_key_for(session);
        if !self.chat_state.queued_prompts.contains_key(&key) {
            return false;
        }
        let local_ids: HashSet<&str> = self
            .history
            .pending_sent_messages
            .get(&key)
            .into_iter()
            .flatten()
            .map(|sent| sent.message.id.as_str())
            .collect();
        let confirmed: Vec<_> = self
            .history
            .messages
            .iter()
            .filter(|message| {
                !local_ids.contains(message.id.as_str())
                    && !self.chat_state.failed_sends.contains_key(&message.id)
            })
            .collect();
        let delivered = self.delivered_queued_ids(&key, &confirmed);
        self.prune_delivered_queue_rows(session_id, &key, delivered)
    }

    fn delivered_queued_ids(
        &self,
        key: &str,
        messages: &[&ChatMessage],
    ) -> HashMap<String, String> {
        let Some(rows) = self.chat_state.queued_prompts.get(key) else {
            return HashMap::new();
        };
        let last_user = messages.iter().rposition(|m| m.role == MessageRole::User);
        let last_reply = messages
            .iter()
            .rposition(|m| m.role == MessageRole::Assistant);
        let mut matched = HashSet::new();
        rows.iter()
            .filter_map(|row| {
                if row.preview.as_str() == NEUTRAL_QUEUED_LABEL {
                    return None;
                }
                let id = row.message_id.as_str();
                messages
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(index, message)| {
                        !matched.contains(index)
                            && !self
                                .chat_state
                                .matched_queued_message_ids
                                .contains(&(key.to_string(), message.id.clone()))
                            && (Some(*index) == last_user
                                || last_reply.is_some_and(|reply| reply > *index))
                            && multibot_proto::queued_prompt_matches_message(
                                id,
                                &row.preview,
                                message,
                                Some(*index) == last_user,
                            )
                    })
                    .map(|(index, message)| {
                        matched.insert(index);
                        (row.message_id.clone(), message.id.clone())
                    })
            })
            .collect()
    }

    fn prune_delivered_queue_rows(
        &mut self,
        session_id: &str,
        key: &str,
        delivered: HashMap<String, String>,
    ) -> bool {
        if delivered.is_empty() {
            return false;
        }
        self.remove_queued_prompt_rows(key, |row| delivered.contains_key(&row.message_id));
        for (message_id, transcript_id) in delivered {
            self.chat_state
                .matched_queued_message_ids
                .insert((key.to_string(), transcript_id));
            if self
                .chat_state
                .pruned_queued_ids
                .insert((key.to_string(), message_id.clone()))
                && let Some(tx) = self.tx_for_host(self.active_session_host())
            {
                let _ = tx.send(ClientRequest::CancelQueuedPrompt {
                    session_id: session_id.into(),
                    message_id,
                });
            }
        }
        true
    }

    fn remove_queued_prompt_rows(
        &mut self,
        key: &str,
        mut remove: impl FnMut(&QueuedTrayRow) -> bool,
    ) {
        if let Some(queue) = self.chat_state.queued_prompts.get_mut(key) {
            queue.retain(|row| !remove(row));
            if queue.is_empty() {
                self.chat_state.queued_prompts.remove(key);
            }
        }
    }

    pub(crate) fn force_send_server_queued_prompt(&mut self, message_id: &str) {
        let Some(session) = self.selection.selected_session.clone() else {
            return;
        };
        let host = self.active_session_host().to_string();
        let key = self.session_key_for(&session);
        let Some(text) = self
            .chat_state
            .queued_prompts
            .get(&key)
            .and_then(|rows| rows.iter().find(|row| row.message_id == message_id))
            .map(|row| row.preview.clone())
        else {
            return;
        };
        let pending = self
            .history
            .pending_sent_messages
            .get(&key)
            .and_then(|pending| {
                pending
                    .iter()
                    .find(|sent| sent.message.id == message_id)
                    .or_else(|| {
                        pending.iter().find(|sent| {
                            !self
                                .chat_state
                                .forcing_prompts
                                .get(&key)
                                .is_some_and(|ids| ids.contains_key(&sent.message.id))
                                && multibot_proto::queued_prompt_preview(&sent.message.text)
                                    == multibot_proto::queued_prompt_preview(&text)
                        })
                    })
                    .map(|sent| (sent.message.id.clone(), sent.message.text.clone()))
            });
        let text = self
            .history
            .messages
            .iter()
            .find(|message| message.id == message_id)
            .map(|message| message.text.clone())
            .or_else(|| pending.as_ref().map(|(_, text)| text.clone()))
            .unwrap_or(text);
        let sent = self.tx_for_host(&host).is_some_and(|tx| {
            tx.send(ClientRequest::ForceSendQueuedPrompt {
                session_id: session.id.clone(),
                message_id: message_id.to_string(),
            })
            .is_ok()
        });
        if !sent {
            self.notice = Some("Could not force send the queued message: not connected".into());
            return;
        }
        self.chat_state
            .forcing_prompts
            .entry(key.clone())
            .or_default()
            .insert(
                message_id.into(),
                multibot_proto::queued_prompt_preview(&text),
            );
        self.remove_queued_prompt_rows(&key, |row| row.message_id == message_id);
        // A locally queued send may already have a hidden pending bubble under a local ID.
        if let Some((pending_id, _)) = pending {
            if let Some(pending) = self.history.pending_sent_messages.get_mut(&key) {
                pending.retain(|sent| sent.message.id != pending_id);
            }
            self.history
                .messages
                .retain(|message| message.id != pending_id);
        }
        self.record_pending_sent_message(&host, &session, message_id.into(), text);
    }

    /// Asks the daemon to drop a prompt from its server-side queue. The row leaves the tray when
    /// the daemon answers `cancelled` (or `not_found`, once it already ran).
    pub(crate) fn cancel_server_queued_prompt(&mut self, message_id: &str) {
        let Some(session) = self.selection.selected_session.clone() else {
            return;
        };
        let host = self.active_session_host().to_string();
        let sent = self.tx_for_host(&host).is_some_and(|tx| {
            tx.send(ClientRequest::CancelQueuedPrompt {
                session_id: session.id.clone(),
                message_id: message_id.to_string(),
            })
            .is_ok()
        });
        if !sent {
            self.notice = Some("Could not cancel the queued message: not connected".into());
        }
    }

    /// Cancels a prompt still in the daemon's queue and puts its full text back into the
    /// composer so the user can edit and resend it.
    pub(crate) fn edit_server_queued_prompt(
        &mut self,
        message_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.selection.selected_session.clone() else {
            return;
        };
        let host = self.active_session_host().to_string();
        let key = self.session_key_for(&session);
        let Some(row) = self
            .chat_state
            .queued_prompts
            .get(&key)
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.message_id.as_str() == message_id)
            })
            .cloned()
        else {
            return;
        };
        let sent = self.tx_for_host(&host).is_some_and(|tx| {
            tx.send(ClientRequest::CancelQueuedPrompt {
                session_id: session.id.clone(),
                message_id: message_id.to_string(),
            })
            .is_ok()
        });
        if !sent {
            self.notice = Some("Could not edit the queued message: not connected".into());
            return;
        }
        let preview = if row.preview.as_str() == NEUTRAL_QUEUED_LABEL {
            None
        } else {
            Some(row.preview.clone())
        };
        let matches_preview = |text: &str| {
            preview.as_ref().is_some_and(|expected| {
                multibot_proto::queued_prompt_preview(text).as_str() == expected.as_str()
            })
        };
        let displayed_text = self
            .history
            .messages
            .iter()
            .find(|message| message.id == message_id)
            .map(|message| message.text.clone());
        let pending_text = self
            .history
            .pending_sent_messages
            .get(&key)
            .and_then(|pending| {
                pending
                    .iter()
                    .find(|sent| {
                        sent.message.id == message_id || matches_preview(&sent.message.text)
                    })
                    .map(|sent| sent.message.text.clone())
            });
        let full_text = if !row.full_text.trim().is_empty() && row.full_text != row.preview {
            row.full_text
        } else if let Some(text) = displayed_text.filter(|text| !text.trim().is_empty()) {
            text
        } else if let Some(text) = pending_text.filter(|text| !text.trim().is_empty()) {
            text
        } else if !row.full_text.trim().is_empty() {
            row.full_text
        } else {
            row.preview
        };
        self.chat_state
            .pruned_queued_ids
            .insert((key.clone(), message_id.to_string()));
        self.remove_queued_prompt_rows(&key, |row| row.message_id == message_id);
        let mut removed_ids = HashSet::new();
        if let Some(pending) = self.history.pending_sent_messages.get_mut(&key) {
            pending.retain(|sent| {
                let matched = sent.message.id == message_id
                    || matches_preview(&sent.message.text);
                if matched {
                    removed_ids.insert(sent.message.id.clone());
                }
                !matched
            });
        }
        if self
            .history
            .pending_sent_messages
            .get(&key)
            .is_some_and(Vec::is_empty)
        {
            self.history.pending_sent_messages.remove(&key);
        }
        self.history.messages.retain(|message| {
            message.id != message_id && !removed_ids.contains(&message.id)
        });
        let draft = self.inputs.prompt_input.read(cx).value().to_string();
        let next = if draft.is_empty() {
            full_text
        } else {
            format!("{full_text}\n\n{draft}")
        };
        self.inputs.prompt_input.update(cx, |input, cx| {
            input.set_value(next, window, cx);
            let end = input.value().len();
            input.set_selected_range(end..end, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn send_current_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_current_prompt_with_force(false, window, cx);
    }

    pub(crate) fn send_current_prompt_with_force(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_pending_draft(window, cx);
        // The app answers this one itself, in a chat, a draft and a room alike.
        if self.inputs.prompt_input.read(cx).value().trim() == "/usage-limits" {
            self.inputs
                .prompt_input
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.slash_picker_state.close();
            self.open_usage_limits(cx);
            self.focus_active_surface_default(window, cx);
            return;
        }
        if self.hold_send_for_secrets(force, window, cx) {
            return;
        }
        if self.send_room_message(window, cx) {
            return;
        }
        self.sync_chat_interaction_session(cx);
        if self
            .chat_state
            .pending_harness_switch
            .as_ref()
            .is_some_and(|id| {
                self.selection
                    .selected_session
                    .as_ref()
                    .is_some_and(|s| &s.id == id)
            })
        {
            self.notice = Some("Wait for the provider / harness switch to finish.".into());
            cx.notify();
            return;
        }
        self.follow_chat_from_composer(cx);
        match self.voice.phase {
            multibot_core::voice::DictationPhase::Listening => {
                self.voice.submit_after_finish = true;
                self.toggle_dictation(window, cx);
                return;
            }
            multibot_core::voice::DictationPhase::Finishing => {
                self.voice.submit_after_finish = true;
                return;
            }
            multibot_core::voice::DictationPhase::Off => {}
        }
        let raw_content = self.inputs.prompt_input.read(cx).content();
        let raw = self.bound_mention_prompt(cx);
        let trimmed = raw.trim().to_string();
        if self.selection.selected_session.is_none()
            && let Some(draft) = self.chat_state.draft_session.clone()
        {
            if draft.agent != AgentKind::Shell
                && trimmed.is_empty()
                && self.chat_state.pending_attachments.is_empty()
            {
                return;
            }
            let mut expanded = trimmed.clone();
            if expanded.is_empty() {
                expanded = self
                    .chat_state
                    .pending_attachments
                    .iter()
                    .map(|att| att.inserted_token.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            if self.chat_state.draft_upload_task.is_some() {
                return;
            }
            let remote_ssh_host = cx.try_global::<SharedAppStore>().and_then(|store| {
                let target = store
                    .host_connections
                    .get(&draft.host)
                    .map(|h| &h.target)
                    .or({
                        if store.host_connections.is_empty() {
                            store.connected_target.as_ref()
                        } else {
                            None
                        }
                    });
                match target {
                    Some(DaemonTarget::RemoteSsh { host, .. }) => Some(host.clone()),
                    _ => None,
                }
            });
            let screencast2 = if draft.agent == AgentKind::Shell {
                None
            } else {
                screencast2_config_for(&self.chat_state.pending_attachments)
            };
            if draft.agent != AgentKind::Shell
                && !self.chat_state.pending_attachments.is_empty()
                && (remote_ssh_host.is_some() || screencast2.is_some())
            {
                let staged = self.chat_state.pending_attachments.clone();
                let options = self.chat_state.draft_options.clone();
                let rt = self.runtime.clone();
                let upload_dir = self.next_local_message_id();
                self.chat_state.draft_upload_task = Some(cx.spawn_in(window, async move |this, cx| {
                    let staged_upload = staged.clone();
                    let upload_result = rt.spawn(async move {
                        resolve_staged_attachments(
                            &staged_upload,
                            remote_ssh_host.as_ref(),
                            &upload_dir,
                            screencast2.as_ref(),
                            &MultibotSettings::image_cache_dir(),
                        )
                        .await
                    }).await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.chat_state.draft_upload_task = None;
                        if this.chat_state.draft_session.as_ref() != Some(&draft)
                            || this.inputs.prompt_input.read(cx).content() != raw_content
                            || this.chat_state.pending_attachments != staged
                            || this.chat_state.draft_options != options {
                            this.notice = Some("Draft changed during upload. Press Enter to send it.".into());
                            cx.notify();
                            return;
                        }
                        match upload_result {
                            Ok(Ok(replacements)) => {
                                let payload = substitute_uploaded_attachment_paths(&expanded, &replacements);
                                this.submit_blank_draft(draft.agent, Some(payload), window, cx);
                            }
                            _ => {
                                this.notice = Some("Attachment upload failed. Your draft is still here; press Enter to retry.".into());
                                cx.notify();
                            }
                        }
                    });
                }));
                return;
            }
            let replacements = self
                .chat_state
                .pending_attachments
                .iter()
                .map(|att| (att.inserted_token.clone(), att.path.display().to_string()))
                .collect::<Vec<_>>();
            expanded = substitute_uploaded_attachment_paths(&expanded, &replacements);
            let prompt = (draft.agent != AgentKind::Shell).then_some(expanded);
            self.submit_blank_draft(draft.agent, prompt, window, cx);
            return;
        }
        if trimmed.is_empty()
            && self.chat_state.pending_attachments.is_empty()
            && (!force || self.chat_state.reply_quote.is_none())
        {
            return;
        }
        let Some(session) = self.selection.selected_session.clone() else {
            self.notice = Some("Select a session first.".into());
            cx.notify();
            return;
        };

        let key = self.session_key_for(&session);
        if session.agent == AgentKind::Codex && matches!(trimmed.as_str(), "/exit" | "/quit") {
            self.inputs
                .prompt_input
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.slash_picker_state.close();
            self.dissolve_session_key(&key, cx);
            return;
        }
        // Before the reactivation below: forking a closed chat must not reopen it.
        if let Some(title) = crate::chat_fork::fork_title_from_input(&trimmed) {
            if self.fork_selected_session(title, cx) {
                self.record_sent_slash_commands(session.agent, cx);
                self.inputs
                    .prompt_input
                    .update(cx, |state, cx| state.set_value("", window, cx));
                self.slash_picker_state.close();
            }
            return;
        }
        if self
            .sidebar_state
            .workspace_store
            .session_lifecycle(&key, &session, now_unix_ms())
            == multibot_core::workspaces::SessionLifecycle::Dissolved
            && !self.reactivate_session_key(&key, cx)
        {
            self.notice = Some("Reconnect to this chat's host before reactivating it.".into());
            cx.notify();
            return;
        }

        self.record_sent_slash_commands(session.agent, cx);

        // Intercept `/rename <new title>` locally for every harness, so the rename goes to
        // `multibotd` (which mirrors it natively) instead of the CLI's own slash handler.
        if let Some(new_title) = rename_title_from_input(&trimmed) {
            let key = self.session_key_for(&session);
            self.inputs.prompt_input.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
            self.slash_picker_state.close();
            self.commit_session_rename(&key, &new_title, cx);
            return;
        }

        self.clear_stopped_notice(&key);
        self.chat_state.session_drafts.remove(&key);
        self.chat_state.turn_notices.remove(&key);
        let quote = self.chat_state.reply_quote.take();
        let snippets = std::mem::take(&mut self.chat_state.quoted_snippets);
        self.chat_state.selection_quote_popover = None;
        let staged = std::mem::take(&mut self.chat_state.pending_attachments);
        let mut expanded = trimmed;
        if expanded.is_empty() && !staged.is_empty() {
            expanded = staged
                .iter()
                .map(|attachment| attachment.inserted_token.as_str())
                .collect::<Vec<_>>()
                .join(" ");
        }
        let payload = if force && expanded.is_empty() {
            quote
                .as_ref()
                .map(|q| format_quote_block(&q.full_text))
                .unwrap_or_default()
        } else {
            compose_quoted_reply(quote.as_ref().map(|q| q.full_text.as_str()), &expanded)
        };
        let quoted_id = quote.as_ref().map(|q| q.message_id.clone());

        self.inputs.prompt_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.slash_picker_state.close();
        if payload.is_empty() {
            return;
        }

        let session_host = self.active_session_host().to_string();
        let remote_ssh_host = cx.try_global::<SharedAppStore>().and_then(|store| {
            let target = store
                .host_connections
                .get(&session_host)
                .map(|h| &h.target)
                .or({
                    if store.host_connections.is_empty() {
                        store.connected_target.as_ref()
                    } else {
                        None
                    }
                });
            match target {
                Some(DaemonTarget::RemoteSsh { host, .. }) => Some(host.clone()),
                _ => None,
            }
        });

        let screencast2 = screencast2_config_for(&staged);
        if !staged.is_empty() && (remote_ssh_host.is_some() || screencast2.is_some()) {
            let rt = self.runtime.clone();
            let staged_for_upload = staged.clone();
            let target_session_dir = session.id.clone();
            cx.spawn_in(window, async move |this, cx| {
                let upload_result = rt
                    .spawn(async move {
                        resolve_staged_attachments(
                            &staged_for_upload,
                            remote_ssh_host.as_ref(),
                            &target_session_dir,
                            screencast2.as_ref(),
                            &MultibotSettings::image_cache_dir(),
                        )
                        .await
                    })
                    .await;

                let _ = this.update_in(cx, |this, window, cx| match upload_result {
                    Ok(Ok(replacements)) => {
                        let final_payload =
                            substitute_uploaded_attachment_paths(&payload, &replacements);
                        this.dispatch_text_prompt_for_session(
                            &session_host,
                            session,
                            final_payload,
                            quoted_id,
                            force,
                            cx,
                        );
                    }
                    Ok(Err(err)) => {
                        this.restore_failed_upload_draft(
                            &key,
                            raw_content,
                            quote,
                            snippets,
                            staged,
                            format!("Attachment upload failed: {err}"),
                            window,
                            cx,
                        );
                    }
                    Err(join_err) => {
                        this.restore_failed_upload_draft(
                            &key,
                            raw_content,
                            quote,
                            snippets,
                            staged,
                            format!("Attachment upload task failed: {join_err}"),
                            window,
                            cx,
                        );
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }

        let payload = if staged.is_empty() {
            payload
        } else {
            let replacements: Vec<(String, String)> = staged
                .iter()
                .map(|att| (att.inserted_token.clone(), att.path.display().to_string()))
                .collect();
            substitute_uploaded_attachment_paths(&payload, &replacements)
        };
        self.dispatch_text_prompt_for_session(
            &session_host,
            session,
            payload,
            quoted_id,
            force,
            cx,
        );
    }

    fn submit_blank_draft(
        &mut self,
        agent: AgentKind,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = &self.chat_state.draft_session else {
            return;
        };
        let cwd = self.resolve_draft_cwd(draft);
        let workspace_id = draft.workspace_id.clone();
        if self.spawn_new_session(agent, cwd, None, prompt, cx) {
            self.record_sent_slash_commands(agent, cx);
            // The draft's workspace wins over the live sidebar scope.
            self.selection.pending_spawn_workspace_id = workspace_id;
            // The next Ctrl+T goes back to the usual AI harness after a Shell.
            if agent != AgentKind::Shell {
                self.chat_state.last_draft_agent = Some(agent);
            }
            self.chat_state.draft_session = None;
            self.chat_state.pending_attachments.clear();
            self.chat_state.draft_options = SessionOptions::default();
            self.chat_state.composer_menu_open = false;
            self.slash_picker_state.close();
            self.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn restore_failed_upload_draft(
        &mut self,
        target_session_key: &str,
        raw_prompt: InputContent,
        quote: Option<ReplyQuote>,
        snippets: Vec<QuotedSnippet>,
        staged: Vec<StagedAttachment>,
        err_msg: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = Some(err_msg);
        let same_session = self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| self.session_key_for(s) == target_session_key);
        let prompt_empty = self.inputs.prompt_input.read(cx).value().trim().is_empty();
        if same_session
            && prompt_empty
            && self.chat_state.pending_attachments.is_empty()
            && self.chat_state.quoted_snippets.is_empty()
        {
            self.chat_state.pending_attachments = staged;
            self.chat_state.quoted_snippets = snippets;
            if self.chat_state.reply_quote.is_none() {
                self.chat_state.reply_quote = quote;
            }
            self.inputs.prompt_input.update(cx, |state, cx| {
                state.set_value(raw_prompt, window, cx);
            });
        }
        cx.notify();
    }
}

/// The title a `/rename <title>` line asks for, or `None` when this is not a rename.
///
/// Shared by every harness: Claude, Pi, Codex and Antigravity all rename the same way here,
/// so the daemon can mirror the name into that harness's own storage.
pub(crate) fn rename_title_from_input(input: &str) -> Option<String> {
    input
        .strip_prefix("/rename ")
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_input_is_recognised_with_its_title_for_every_harness() {
        assert_eq!(
            rename_title_from_input("/rename  Inne Design Lead ").as_deref(),
            Some("Inne Design Lead")
        );
        assert_eq!(
            rename_title_from_input("/rename Fix the sidebar").as_deref(),
            Some("Fix the sidebar")
        );
        // The bare picker insert is not a rename, and neither is a different command.
        for input in ["/rename ", "/rename", "/renamed x", "rename x", "/clear"] {
            assert_eq!(rename_title_from_input(input), None, "{input:?}");
        }
        // Every harness reads the same composer, so the same line renames all four.
        for agent in [
            multibot_proto::AgentKind::Claude,
            multibot_proto::AgentKind::Codex,
            multibot_proto::AgentKind::Pi,
            multibot_proto::AgentKind::Antigravity,
        ] {
            assert!(
                rename_title_from_input("/rename Shared Name").is_some(),
                "{agent:?}"
            );
        }
    }
}
