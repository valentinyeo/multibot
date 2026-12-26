use super::*;

impl MultibotView {
    /// Matches and consumes an App-scoped `pending_older_page_before` entry for a `ServerEvent::History`.
    ///
    /// First prunes any stale queued `req_before` entries where the transcript was truncated/rotated
    /// past `req_before` (`file_size < req_before`). Then pops a matching entry (preferring an exact
    /// `lo == req_before` match, falling back to `lo <= req_before`) and returns `true`.
    #[cfg(test)]
    pub(super) fn consume_shared_older_page_hint(cx: &mut App, server_ev: &ServerEvent) -> bool {
        let ServerEvent::History {
            session_id,
            latest_offset,
            file_size,
            ..
        } = server_ev
        else {
            return false;
        };
        if !cx.has_global::<SharedAppStore>() {
            return false;
        }
        Self::consume_older_page_hint(cx, session_id, *latest_offset, *file_size)
    }

    pub(super) fn consume_host_older_page_hint(
        cx: &mut App,
        host: &str,
        event: &ServerEvent,
    ) -> bool {
        let ServerEvent::History {
            session_id,
            latest_offset,
            file_size,
            ..
        } = event
        else {
            return false;
        };
        let key = format!("{}:{host}{session_id}", host.len());
        Self::consume_older_page_hint(cx, &key, *latest_offset, *file_size)
    }

    pub(super) fn consume_older_page_hint(
        cx: &mut App,
        session_id: &str,
        latest_offset: Option<u64>,
        file_size: Option<u64>,
    ) -> bool {
        let store = cx.global_mut::<SharedAppStore>();
        let Some(queue) = store.pending_older_page_before.get_mut(session_id) else {
            return false;
        };
        if let Some(fs) = file_size {
            queue.retain(|&req_before| req_before <= fs);
        }
        let matched = if let Some(lo) = latest_offset {
            if let Some(pos) = queue
                .iter()
                .position(|&req_before| lo == req_before)
                .or_else(|| queue.iter().position(|&req_before| lo <= req_before))
            {
                queue.remove(pos);
                true
            } else {
                false
            }
        } else {
            false
        };
        if queue.is_empty() {
            store.pending_older_page_before.remove(session_id);
        }
        matched
    }

    pub(crate) fn next_local_message_id(&mut self) -> String {
        self.history.next_local_message_id += 1;
        format!("local-msg-{}", self.history.next_local_message_id)
    }

    pub(crate) fn record_pending_sent_message(
        &mut self,
        host: &str,
        session: &SessionSummary,
        id: String,
        text: String,
    ) {
        let key = canonical_session_key(host, session.agent, &session.id);
        self.clear_stopped_notice(&key);
        self.chat_state
            .voice_transcript_receipts
            .remove(&(host.to_string(), session.id.clone()));
        let selected = self.selection.selected_session.as_ref().is_some_and(|s| {
            self.active_session_host() == host && s.id == session.id && s.agent == session.agent
        });
        let server_msgs = self
            .history
            .chat_cache
            .get(&CacheKey::new(host, session.agent, &session.id))
            .map(|cached| cached.messages.clone())
            .unwrap_or_else(|| {
                if selected {
                    self.history
                        .messages
                        .iter()
                        .filter(|m| {
                            !self.chat_state.failed_sends.contains_key(&m.id)
                                && !self.history.pending_sent_messages.get(&key).is_some_and(
                                    |pending| pending.iter().any(|p| p.message.id == m.id),
                                )
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                }
            });
        self.begin_awaiting_reply(&key, host, session, &id, &text, &server_msgs);
        let baseline_user_ids = server_msgs
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .map(|m| m.id.clone())
            .collect();
        let pending = self
            .history
            .pending_sent_messages
            .entry(key.clone())
            .or_default();
        pending.push(PendingSentMessage {
            awaiting_reply: true,
            message: ChatMessage {
                id: id.clone(),
                role: MessageRole::User,
                text: text.clone(),
                timestamp_ms: Some(now_unix_ms()),
                ..Default::default()
            },
            baseline_user_ids,
        });
        if selected {
            self.selection.last_dispatched_prompt = Some((id, text));
            self.history.messages = self.preserve_local_messages(&key, server_msgs);
            self.selection.selected_session.as_mut().unwrap().working = true;
            self.chat_state.scroll.sent_message();
            self.chat_state.prepend_scroll_anchor = None;
            self.chat_state.reload_scroll_anchor = None;
            self.chat_state.scroll_handle.scroll_to_bottom();
        }
    }

    pub(crate) fn preserve_local_messages(
        &mut self,
        session_key: &str,
        server_msgs: Vec<ChatMessage>,
    ) -> Vec<ChatMessage> {
        self.observe_turn_snapshot(session_key, &server_msgs);
        let mut out = server_msgs;
        let mut unconfirmed = Vec::new();
        let mut newly_skipped = Vec::new();
        let queued_ids: HashSet<_> = self
            .history
            .pending_sent_messages
            .get(session_key)
            .into_iter()
            .flatten()
            .filter(|p| self.is_server_queued_message(session_key, &p.message))
            .map(|p| p.message.id.clone())
            .collect();
        let protected_ids: HashSet<_> = {
            let shared = self.outbox.shared_chat_outbox.lock().ok();
            let outbox = shared
                .as_ref()
                .map(|shared| &shared.outbox)
                .unwrap_or(&self.outbox.chat_outbox);
            self.history
                .pending_sent_messages
                .get(session_key)
                .into_iter()
                .flatten()
                .filter(|p| {
                    queued_ids.contains(&p.message.id)
                        || self.outbox.outbox_msg_map.contains_key(&p.message.id)
                        || outbox.entries.iter().any(|entry| {
                            parse_outbox_session_key(&entry.session_key).is_some_and(
                                |(host, agent, sid)| {
                                    canonical_session_key(host, agent, sid) == session_key
                                        && entry.text == p.message.text
                                },
                            )
                        })
                        || self
                            .chat_state
                            .forcing_prompts
                            .get(session_key)
                            .is_some_and(|rows| {
                                rows.iter().any(|(id, preview)| {
                                    multibot_proto::queued_prompt_matches_message(
                                        id, preview, &p.message, true,
                                    )
                                })
                            })
                })
                .map(|p| p.message.id.clone())
                .collect()
        };
        let mut echoed_forcing_ids = HashSet::new();
        if let Some(pending) = self.history.pending_sent_messages.get_mut(session_key) {
            let users: Vec<_> = out.iter().filter(|m| m.role == MessageRole::User).collect();
            let mut consumed_user_ids = HashSet::new();
            pending.retain_mut(|sent| {
                // Keep earlier echoes consumed even after their pending sends are removed.
                sent.baseline_user_ids
                    .extend(consumed_user_ids.iter().cloned());
                if let Some(message) = users.iter().find(|m| {
                    !sent.baseline_user_ids.contains(&m.id)
                        && multibot_proto::prompt_text_matches_delivered(
                            &sent.message.text,
                            &m.text,
                        )
                }) {
                    consumed_user_ids.insert(message.id.clone());
                    if let Some(rows) = self.chat_state.forcing_prompts.get(session_key) {
                        echoed_forcing_ids.extend(
                            rows.iter()
                                .filter(|(id, preview)| {
                                    multibot_proto::queued_prompt_matches_message(
                                        id,
                                        preview,
                                        &sent.message,
                                        true,
                                    )
                                })
                                .map(|(id, _)| id.clone()),
                        );
                    }
                    false
                } else {
                    true
                }
            });
            pending.retain(|sent| {
                if protected_ids.contains(&sent.message.id) {
                    return true;
                }
                match overtaking_user_message(&out, sent, &consumed_user_ids) {
                    Some(before_message_id) => {
                        newly_skipped.push((sent.message.clone(), before_message_id));
                        false
                    }
                    None => true,
                }
            });
            unconfirmed.extend(
                pending
                    .iter()
                    .filter(|p| !queued_ids.contains(&p.message.id))
                    .map(|p| p.message.clone()),
            );
            if pending.is_empty() {
                self.history.pending_sent_messages.remove(session_key);
            }
        }
        if let Some(rows) = self.chat_state.forcing_prompts.get_mut(session_key) {
            rows.retain(|id, _| !echoed_forcing_ids.contains(id));
            if rows.is_empty() {
                self.chat_state.forcing_prompts.remove(session_key);
            }
        }
        for (message, before_message_id) in newly_skipped {
            if self
                .chat_state
                .awaiting_reply_sessions
                .get(session_key)
                .is_some_and(|turn| turn.message_id == message.id)
            {
                self.chat_state.awaiting_reply_sessions.remove(session_key);
            }
            self.chat_state.failed_sends.insert(
                message.id.clone(),
                FailedSend {
                    message_id: message.id,
                    text: message.text,
                    reason: SKIPPED_SEND_REASON.into(),
                    skipped: Some(crate::chat_view::SkippedSend {
                        session_key: session_key.into(),
                        before_message_id,
                    }),
                },
            );
        }
        self.place_skipped_sends(session_key, &mut out);
        out.extend(unconfirmed);
        if self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|session| self.session_key_for(session) == session_key)
        {
            let existing_ids: HashSet<_> = out.iter().map(|m| m.id.clone()).collect();
            for msg in &self.history.messages {
                if self.chat_state.failed_sends.contains_key(&msg.id)
                    && !existing_ids.contains(&msg.id)
                {
                    out.push(msg.clone());
                }
            }
        }
        out
    }

    /// Puts each skipped send of `session_key` just above the newer user message that
    /// overtook it, so it never shows below a turn it never reached. A skipped send whose
    /// echo landed after all (an interrupt can legitimately reorder a queue) is cleared.
    fn place_skipped_sends(&mut self, session_key: &str, out: &mut Vec<ChatMessage>) {
        let mut skipped: Vec<_> = self
            .chat_state
            .failed_sends
            .values()
            .filter_map(|failed| {
                let anchor = failed
                    .skipped
                    .as_ref()
                    .filter(|s| s.session_key == session_key)?;
                Some((
                    failed.message_id.clone(),
                    failed.text.clone(),
                    anchor.before_message_id.clone(),
                ))
            })
            .collect();
        skipped.sort_by(|a, b| local_send_order(&a.0).cmp(&local_send_order(&b.0)));
        let mut front = 0;
        for (id, text, before) in skipped {
            let at = match out.iter().position(|m| m.id == before) {
                Some(anchor) => {
                    let echoed_late = out[anchor..].iter().any(|m| {
                        m.role == MessageRole::User
                            && !self.chat_state.failed_sends.contains_key(&m.id)
                            && multibot_proto::prompt_text_matches_delivered(&text, &m.text)
                    });
                    if echoed_late {
                        self.chat_state.failed_sends.remove(&id);
                        continue;
                    }
                    anchor
                }
                // The overtaking turn is outside the loaded window, so everything shown is
                // newer: keep the skipped send above it.
                None => {
                    let at = front;
                    front += 1;
                    at
                }
            };
            out.insert(
                at,
                ChatMessage {
                    id,
                    role: MessageRole::User,
                    text,
                    timestamp_ms: Some(now_unix_ms()),
                    ..Default::default()
                },
            );
        }
    }

    /// Remembers the message at the viewport's top edge before a live History reload
    /// replaces the list, so `on_children_prepainted` can restore the reading spot.
    fn capture_reload_scroll_anchor(&mut self) {
        if self.history.messages.is_empty()
            || self.chat_state.scroll.follow_bottom
            || self.chat_state.scroll.is_scroll_settling()
            || self.chat_state.prepend_scroll_anchor.is_some()
            || self.chat_state.reload_scroll_anchor.is_some()
        {
            return;
        }
        let handle = &self.chat_state.scroll_handle;
        if handle.children_count() == 0 {
            return;
        }
        let visible = crate::chat_view::project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            self.show_tool_calls(),
        );
        let top = handle.top_item();
        let anchor_msg_id = visible.get(top).map(|vis| vis.message.id.clone());
        let item_top_offset = handle
            .bounds_for_item(top)
            .map(|item| item.top() + handle.offset().y - handle.bounds().top())
            .unwrap_or_else(|| px(0.0));
        let fallback_distance_from_bottom =
            px(f32::from(handle.max_offset().y + handle.offset().y).max(0.0));
        self.chat_state.reload_scroll_anchor = Some(crate::chat_view::ReloadScrollAnchor {
            anchor_msg_id,
            item_top_offset,
            fallback_distance_from_bottom,
        });
    }

    pub(super) fn apply_history_event(
        &mut self,
        ev: ServerEvent,
        is_older_page_hint: bool,
    ) -> bool {
        let ServerEvent::History {
            ref session_id,
            ref messages,
            oldest_offset,
            latest_offset,
            has_more,
            file_size,
            ref todos,
            ..
        } = ev
        else {
            return false;
        };

        let cache_key = self
            .history
            .active_switch_token
            .as_ref()
            .filter(|t| t.key.session_id == *session_id)
            .map(|t| t.key.clone())
            .or_else(|| {
                self.history
                    .pending_switch_tokens
                    .get(session_id)
                    .map(|t| t.key.clone())
            })
            .or_else(|| {
                self.session_inputs()
                    .into_iter()
                    .find(|s| s.host == self.active_session_host() && s.summary.id == *session_id)
                    .map(|s| CacheKey::new(s.host, s.summary.agent, &s.summary.id))
                    .or_else(|| {
                        self.selection
                            .selected_session
                            .as_ref()
                            .filter(|s| s.id == *session_id)
                            .map(|s| CacheKey::new(self.active_session_host(), s.agent, &s.id))
                    })
            });
        let cached_entry = cache_key
            .as_ref()
            .and_then(|k| self.history.chat_cache.get(k));
        let cached_oldest_offset = cached_entry.map(|c| c.oldest_offset);
        let cached_file_size = cached_entry.map(|c| c.file_size);
        let is_truncated_eof_tail =
            file_size.is_some_and(|fs| cached_file_size.is_some_and(|cfs| cfs > 0 && fs < cfs));

        // Older-page pagination detection (works across ALL multi-window broadcast receivers
        // via App-scoped `is_older_page_hint` without misclassifying active `.jsonl` transcripts
        // that end with an unterminated partial trailing line where `latest_offset < file_size`).
        // Truncated/rotated transcripts ALWAYS replace stale cache instead of prepending.
        let is_older_page = !is_truncated_eof_tail
            && (is_older_page_hint
                || self
                    .history
                    .pending_older_page_before
                    .get(session_id)
                    .copied()
                    .is_some_and(|req_before| {
                        file_size.is_none_or(|fs| req_before <= fs)
                            && latest_offset.is_some_and(|lo| lo <= req_before)
                    })
                || cached_oldest_offset
                    .is_some_and(|co| co > 0 && latest_offset.is_some_and(|lo| lo <= co)));

        let queue_changed =
            !is_older_page && self.clear_echoed_queued_prompts(session_id, messages);
        if is_older_page {
            self.history.pending_older_page_before.remove(session_id);
            let Some(key) = cache_key else {
                return false;
            };
            let Some(mut cached) = self.history.chat_cache.get(&key).cloned() else {
                // This window does not hold the cached tail for this session: ignore cleanly
                // without overwriting Tier-2 disk cache or touching this window's active view.
                return false;
            };
            let Some(lo) = latest_offset else {
                return false;
            };
            // Enforce exact boundary contiguity: ignore already-prepended pages (`oldest_offset < lo`)
            // AND non-contiguous pages from sibling windows at a deeper pagination offset
            // (`oldest_offset > lo`) so no permanent unreachable middle gap can ever be created.
            if cached.oldest_offset != lo {
                return false;
            }

            let existing_ids: HashSet<String> =
                cached.messages.iter().map(|m| m.id.clone()).collect();
            let mut combined: Vec<ChatMessage> = messages
                .iter()
                .filter(|m| !existing_ids.contains(&m.id))
                .cloned()
                .collect();
            let added_count = combined.len();
            combined.append(&mut cached.messages);
            cached.messages = combined;
            if let Some(oo) = oldest_offset {
                cached.oldest_offset = oo;
            }
            cached.has_more = has_more;
            // Preserve `consumed_offset`, `file_size`, and `probe_sha256` (EOF probe).
            // `ChatCache::put` updates Tier-1 memory LRU ONLY (never overwrites Tier-2 disk).
            let session_key = canonical_session_key(&key.host, key.agent, &key.session_id);
            let older_user_ids: HashSet<String> = messages
                .iter()
                .filter(|m| m.role == MessageRole::User && !existing_ids.contains(&m.id))
                .map(|m| m.id.clone())
                .collect();
            if let Some(pending) = self.history.pending_sent_messages.get_mut(&session_key) {
                for sent in pending {
                    sent.baseline_user_ids
                        .extend(older_user_ids.iter().cloned());
                }
            }
            self.history.chat_cache.put(key, cached.clone());

            if self
                .selection
                .selected_session
                .as_ref()
                .is_some_and(|s| s.id == *session_id)
            {
                if added_count > 0 {
                    if !self.chat_state.scroll.follow_bottom
                        && self.chat_state.scroll.pending_scroll == PendingScrollTarget::None
                    {
                        let handle = &self.chat_state.scroll_handle;
                        self.chat_state.prepend_scroll_anchor =
                            Some((handle.max_offset().y, handle.offset()));
                        self.chat_state.reload_scroll_anchor = None;
                    }
                    self.chat_state.scroll.prepended(added_count);
                    if self.chat_state.scroll.follow_bottom {
                        self.chat_state.scroll.pending_scroll = PendingScrollTarget::Bottom;
                    }
                }
                self.history.messages = self.preserve_local_messages(&session_key, cached.messages);
                self.chat_state
                    .reconcile_local_reactions(&self.history.messages);
                if self.chat_state.find_open {
                    let q = self.chat_state.find_query.clone();
                    self.chat_state.update_find_query(
                        q,
                        &self.history.messages,
                        self.show_tool_calls(),
                    );
                }
                return added_count > 0 || oldest_offset.is_some();
            }
            return false;
        }

        // Non-older tail History: clear any stale pending older-page marker so a subsequent
        // truncated/rotated tail can never be misclassified as an older page.
        self.history.pending_older_page_before.remove(session_id);

        let source_path = self
            .session_inputs()
            .into_iter()
            .find(|s| s.host == self.active_session_host() && s.summary.id == *session_id)
            .map(|s| s.summary.source_path.clone())
            .or_else(|| {
                self.selection
                    .selected_session
                    .as_ref()
                    .map(|s| s.source_path.clone())
            })
            .unwrap_or_default();

        let token = self
            .history
            .pending_switch_tokens
            .get(session_id)
            .cloned()
            .or_else(|| {
                self.history
                    .active_switch_token
                    .as_ref()
                    .filter(|t| t.key.session_id == *session_id)
                    .cloned()
            });

        if let Some(token) = token {
            match self
                .history
                .chat_cache
                .reconcile_server_event(&token, source_path, &ev)
            {
                Some(ReconcileOutcome::AppliedToActive) => {
                    self.capture_reload_scroll_anchor();
                    if let Some(cached) = self.history.chat_cache.get(&token.key) {
                        self.history.messages = self.preserve_local_messages(
                            &canonical_session_key(
                                &token.key.host,
                                token.key.agent,
                                &token.key.session_id,
                            ),
                            cached.messages.clone(),
                        );
                    }
                    self.chat_state
                        .scroll
                        .history_loaded(&self.history.messages, false);
                    self.chat_state
                        .reconcile_local_reactions(&self.history.messages);
                    if !todos.is_empty() || self.chat_state.session_todos.contains_key(session_id) {
                        self.chat_state
                            .session_todos
                            .insert(session_id.clone(), todos.clone());
                    }
                    if self.chat_state.find_open {
                        let q = self.chat_state.find_query.clone();
                        self.chat_state.update_find_query(
                            q,
                            &self.history.messages,
                            self.show_tool_calls(),
                        );
                    }
                    return true;
                }
                Some(ReconcileOutcome::UpdatedBackgroundOnly)
                | Some(ReconcileOutcome::PreservedCachedOnError)
                | Some(ReconcileOutcome::UncachedError { .. })
                | None => return queue_changed,
            }
        }

        if self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| s.id == *session_id)
        {
            let key = self.session_key_for(self.selection.selected_session.as_ref().unwrap());
            self.capture_reload_scroll_anchor();
            self.history.messages = self.preserve_local_messages(&key, messages.clone());
            self.chat_state
                .scroll
                .history_loaded(&self.history.messages, false);
            self.chat_state
                .reconcile_local_reactions(&self.history.messages);
            if !todos.is_empty() {
                self.chat_state
                    .session_todos
                    .insert(session_id.clone(), todos.clone());
            }
            if self.chat_state.find_open {
                let q = self.chat_state.find_query.clone();
                self.chat_state.update_find_query(
                    q,
                    &self.history.messages,
                    self.show_tool_calls(),
                );
            }
            return true;
        }
        queue_changed
    }

    /// Reconciles a `ServerEvent::HistoryAppend`, returning `(visible_change, sessions_changed)`.
    pub(super) fn apply_history_append_event(&mut self, ev: ServerEvent) -> (bool, bool) {
        let ServerEvent::HistoryAppend {
            ref session_id,
            ref messages,
            working,
            ref todos,
            ..
        } = ev
        else {
            return (false, false);
        };
        let queue_changed = self.clear_echoed_queued_prompts(session_id, messages);

        let is_active = self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| s.id == *session_id);
        let added_count = if is_active {
            if !self.chat_state.scroll.is_scroll_settling() {
                let handle = &self.chat_state.scroll_handle;
                let distance = f32::from(handle.max_offset().y + handle.offset().y);
                self.chat_state.scroll.sync_position(distance);
            }
            let existing: HashSet<&str> = self
                .history
                .messages
                .iter()
                .map(|m| m.id.as_str())
                .collect();
            messages
                .iter()
                .filter(|m| !existing.contains(m.id.as_str()))
                .map(|m| m.id.as_str())
                .collect::<HashSet<_>>()
                .len()
        } else {
            0
        };
        let mut visible_changed = false;
        let source_path = self
            .session_inputs()
            .into_iter()
            .find(|s| s.host == self.active_session_host() && s.summary.id == *session_id)
            .map(|s| s.summary.source_path.clone())
            .or_else(|| {
                self.selection
                    .selected_session
                    .as_ref()
                    .map(|s| s.source_path.clone())
            })
            .unwrap_or_default();

        let token = self
            .history
            .pending_switch_tokens
            .get(session_id)
            .cloned()
            .or_else(|| {
                self.history
                    .active_switch_token
                    .as_ref()
                    .filter(|t| t.key.session_id == *session_id)
                    .cloned()
            });

        if let Some(token) = token {
            if matches!(
                self.history
                    .chat_cache
                    .reconcile_server_event(&token, source_path, &ev),
                Some(ReconcileOutcome::AppliedToActive)
            ) {
                if let Some(cached) = self.history.chat_cache.get(&token.key) {
                    self.history.messages = self.preserve_local_messages(
                        &canonical_session_key(
                            &token.key.host,
                            token.key.agent,
                            &token.key.session_id,
                        ),
                        cached.messages.clone(),
                    );
                }
                self.chat_state
                    .reconcile_local_reactions(&self.history.messages);
                if !todos.is_empty() {
                    self.chat_state
                        .session_todos
                        .insert(session_id.clone(), todos.clone());
                }
                if self.chat_state.find_open {
                    let q = self.chat_state.find_query.clone();
                    self.chat_state.update_find_query(
                        q,
                        &self.history.messages,
                        self.show_tool_calls(),
                    );
                }
                visible_changed = true;
            }
        } else if self
            .selection
            .selected_session
            .as_ref()
            .is_some_and(|s| s.id == *session_id)
        {
            let key = self.session_key_for(self.selection.selected_session.as_ref().unwrap());
            let pending_ids: HashSet<_> = self
                .history
                .pending_sent_messages
                .get(&key)
                .into_iter()
                .flatten()
                .map(|p| p.message.id.clone())
                .collect();
            let mut server_msgs: Vec<_> = self
                .history
                .messages
                .iter()
                .filter(|m| {
                    !pending_ids.contains(&m.id)
                        && !self.chat_state.failed_sends.contains_key(&m.id)
                })
                .cloned()
                .collect();
            for msg in messages {
                if !server_msgs.iter().any(|m| m.id == msg.id) {
                    server_msgs.push(msg.clone());
                }
            }
            let reconciled = self.preserve_local_messages(&key, server_msgs);
            visible_changed = reconciled != self.history.messages;
            self.history.messages = reconciled;
            self.chat_state
                .reconcile_local_reactions(&self.history.messages);
            if !todos.is_empty() {
                self.chat_state
                    .session_todos
                    .insert(session_id.clone(), todos.clone());
                visible_changed = true;
            }
        }

        if let Some(session) = self
            .selection
            .selected_session
            .as_ref()
            .filter(|s| s.id == *session_id)
        {
            let key = self.session_key_for(session);
            self.observe_turn_history(&key, messages, working);
        }
        let mut sessions_changed = false;
        if let Some(is_working) = working {
            for s in self
                .connection
                .sessions
                .iter_mut()
                .filter(|_| self.connection.host_statuses.is_empty())
            {
                if s.id == *session_id {
                    s.working = is_working;
                    sessions_changed = true;
                }
            }
            if let Some(ref mut sel) = self.selection.selected_session
                && sel.id == *session_id
            {
                sel.working = is_working;
                visible_changed = true;
            }
            if is_working {}
        }

        // Keep sidebar/Inbox previews live when an assistant reply arrives
        if let Some(last_asst) = messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::Assistant)
        {
            let preview: String = last_asst.text.trim().chars().take(120).collect();
            for s in self
                .connection
                .sessions
                .iter_mut()
                .filter(|_| self.connection.host_statuses.is_empty())
            {
                if s.id == *session_id {
                    s.last_assistant_id = Some(last_asst.id.clone());
                    if !preview.is_empty() {
                        s.last_assistant_preview = Some(preview.clone());
                    }
                    if let Some(ts) = last_asst.timestamp_ms {
                        s.last_assistant_ms = Some(ts);
                        s.updated_at_ms = s.updated_at_ms.max(ts);
                    }
                    sessions_changed = true;
                }
            }
            if let Some(ref mut sel) = self.selection.selected_session
                && sel.id == *session_id
            {
                sel.last_assistant_id = Some(last_asst.id.clone());
                if !preview.is_empty() {
                    sel.last_assistant_preview = Some(preview);
                }
                if let Some(ts) = last_asst.timestamp_ms {
                    sel.last_assistant_ms = Some(ts);
                    sel.updated_at_ms = sel.updated_at_ms.max(ts);
                }
                visible_changed = true;
            }
        }

        if is_active && visible_changed {
            self.chat_state
                .scroll
                .history_appended(&self.history.messages, added_count);
        }
        (visible_changed || queue_changed, sessions_changed)
    }

    pub(crate) fn search_active_session_history(
        &mut self,
        query: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let trimmed = query.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 200 {
            return false;
        }
        let Some(ref sess) = self.selection.selected_session else {
            return false;
        };
        let Some(tx) = self.active_session_tx().cloned() else {
            return false;
        };
        self.history.next_search_request_seq = self.history.next_search_request_seq.wrapping_add(1);
        let request_id = format!("search-{}", self.history.next_search_request_seq);
        self.history.remote_search_request_id = Some(request_id.clone());
        let ok = tx
            .send(ClientRequest::SearchHistory {
                request_id,
                session_id: sess.id.clone(),
                source_path: sess.source_path.clone(),
                agent: sess.agent,
                query: trimmed.to_string(),
            })
            .is_ok();
        cx.notify();
        ok
    }

    pub(crate) fn has_unloaded_older_history(&self) -> bool {
        self.history
            .active_switch_token
            .as_ref()
            .and_then(|t| self.history.chat_cache.get(&t.key))
            .is_some_and(|c| c.has_more && c.oldest_offset > 0)
    }

    pub(crate) fn is_loading_older_history(&self) -> bool {
        self.selection
            .selected_session
            .as_ref()
            .is_some_and(|session| {
                self.history
                    .pending_older_page_before
                    .contains_key(&session.id)
            })
    }

    pub(crate) fn auto_backfill_history(&mut self, cx: &mut Context<Self>) {
        if !self.has_unloaded_older_history()
            || self.is_loading_older_history()
            || self.history.auto_backfill_pages >= 6
        {
            return;
        }
        let Some(cached) = self
            .history
            .active_switch_token
            .as_ref()
            .and_then(|token| self.history.chat_cache.get(&token.key))
        else {
            return;
        };
        // Small fixtures and ordinary short chats must not initiate extra reads.
        if cached.file_size < 256 * 1024 {
            return;
        }
        let visible_count = crate::chat_view::project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            false,
        )
        .iter()
        .filter(|message| {
            matches!(
                message.message.role,
                MessageRole::User | MessageRole::Assistant
            )
        })
        .count();
        if visible_count < 25 && self.load_older_history(cx) {
            self.history.auto_backfill_pages += 1;
        }
    }

    pub(crate) fn load_older_history(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ref sess) = self.selection.selected_session else {
            return false;
        };
        let Some(tx) = self.active_session_tx().cloned() else {
            return false;
        };
        let Some(token) = self.history.active_switch_token.as_ref() else {
            return false;
        };
        let Some(cached) = self.history.chat_cache.get(&token.key) else {
            return false;
        };
        if !cached.has_more || cached.oldest_offset == 0 {
            return false;
        }
        let before = cached.oldest_offset;
        let sess_id = sess.id.clone();
        if self.history.pending_older_page_before.get(&sess_id) == Some(&before) {
            return false;
        }
        let ok = tx
            .send(ClientRequest::ReadHistory {
                session_id: sess_id.clone(),
                source_path: sess.source_path.clone(),
                agent: sess.agent,
                tail: Some(200),
                before_offset: Some(before),
                max_bytes: Some(MAX_SESSION_CACHE_BYTES),
                // `cached.probe_sha256` is the EOF probe at `latest_offset`, NOT at `before_offset`.
                // Passing `None` ensures `multibotd` honors `before_offset` cleanly.
                known_probe: None,
            })
            .is_ok();
        if ok {
            self.history
                .pending_older_page_before
                .insert(sess_id.clone(), before);
            if cx.has_global::<SharedAppStore>() {
                let store = cx.global_mut::<SharedAppStore>();
                let queue = store
                    .pending_older_page_before
                    .entry(if self.connection.host_statuses.is_empty() {
                        sess_id
                    } else {
                        format!(
                            "{}:{}{}",
                            self.active_session_host().len(),
                            self.active_session_host(),
                            sess_id
                        )
                    })
                    .or_default();
                if queue.len() >= 64 {
                    queue.pop_front();
                }
                queue.push_back(before);
            }
        }
        cx.notify();
        ok
    }
}

const SKIPPED_SEND_REASON: &str =
    "Not delivered (skipped before a newer reply) — click Retry to resend";

/// The newer confirmed user message that proves `sent` never reached the agent, if any.
///
/// `sent` matched no echo. A newer user message a later pending send already consumed is
/// proof on its own. One no pending send claims only counts when it sits after a message
/// known at send time that is still loaded, and the agent already answered it. That keeps a
/// re-read transcript with new ids, or a history not loaded at send time, from flagging it.
fn overtaking_user_message(
    messages: &[ChatMessage],
    sent: &PendingSentMessage,
    consumed_user_ids: &HashSet<String>,
) -> Option<String> {
    let newer =
        |m: &ChatMessage| m.role == MessageRole::User && !sent.baseline_user_ids.contains(&m.id);
    if let Some(consumed) = messages
        .iter()
        .find(|m| newer(m) && consumed_user_ids.contains(&m.id))
    {
        return Some(consumed.id.clone());
    }
    let after_known = messages
        .iter()
        .rposition(|m| sent.baseline_user_ids.contains(&m.id))?
        + 1;
    let (index, user) = messages
        .iter()
        .enumerate()
        .skip(after_known)
        .find(|(_, m)| newer(m))?;
    messages[index + 1..]
        .iter()
        .any(|m| m.role == MessageRole::Assistant)
        .then(|| user.id.clone())
}

/// Send order of a local message id (`local-msg-<n>`), so skipped sends keep their order.
fn local_send_order(id: &str) -> (u64, &str) {
    let n = id
        .rsplit('-')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(u64::MAX);
    (n, id)
}
