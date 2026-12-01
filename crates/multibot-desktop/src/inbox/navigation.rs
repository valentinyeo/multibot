use super::*;

impl MultibotView {
    /// The Inbox rows exactly as shown: frozen order while the Inbox is on screen.
    pub(crate) fn compute_inbox_rows(&self, now_ms: i64) -> Vec<InboxRow> {
        self.inbox_display_rows_for(&self.inbox_state.active_split, now_ms)
            .0
    }

    /// Rows for `split` in the order the Inbox shows them, plus how many live updates the
    /// frozen order is holding back. Outside the Inbox surface rows use the live order.
    pub(crate) fn inbox_display_rows_for(
        &self,
        split: &InboxSplit,
        now_ms: i64,
    ) -> (Vec<InboxRow>, usize) {
        let live = self.compute_inbox_rows_for(split, now_ms);
        if self.main_surface != MainSurface::Inbox {
            return (live, 0);
        }
        let context = InboxOrderContext {
            lifecycle: self.inbox_state.lifecycle,
            split: split.clone(),
            filter_query: self.inbox_state.filter_query.clone(),
            unread_only: self.sidebar_state.unread_only,
        };
        let mut frozen = self.inbox_state.frozen_order.borrow_mut();
        let (mut rows, updates) = if let Some(order) = frozen
            .as_ref()
            .filter(|order| order.context == context && !order.keys.is_empty())
        {
            apply_frozen_order(live, &order.keys)
        } else {
            // A new view (or one opened before any session arrived) freezes the live order.
            *frozen = Some(FrozenInboxOrder {
                context,
                keys: live.iter().map(|row| row.session_key.clone()).collect(),
                selected_session_key: None,
            });
            (live, 0)
        };
        if self.inbox_state.lifecycle == SessionLifecycle::Active {
            // Stable sort preserves the frozen order within each bucket.
            rows.sort_by_key(|row| !row.needs_you);
        }
        (rows, updates)
    }

    /// Applies held-back live updates to the Inbox order (`R` or the updates pill).
    pub(crate) fn refresh_inbox_order(&mut self, cx: &mut Context<Self>) {
        let keys = self.inbox_row_keys();
        let selected = keys.get(self.inbox_state.selected_index(&keys)).cloned();
        self.inbox_state.refresh_order();
        let keys = self.inbox_row_keys();
        if let Some(idx) = selected.and_then(|key| keys.iter().position(|k| *k == key)) {
            self.inbox_state.selected_row = idx;
        }
        self.inbox_state.anchor_selection(&keys);
        cx.notify();
    }

    pub(crate) fn inbox_row_keys(&self) -> Vec<String> {
        self.compute_inbox_rows(now_unix_ms())
            .into_iter()
            .map(|row| row.session_key)
            .collect()
    }

    pub(crate) fn compute_inbox_rows_for(&self, split: &InboxSplit, now_ms: i64) -> Vec<InboxRow> {
        let inputs = self.session_inputs();
        self.sidebar_state.workspace_store.query_lifecycle(
            self.inbox_state.lifecycle,
            split,
            &inputs,
            self.sidebar_state.unread_only,
            &self.inbox_state.filter_query,
            now_ms,
        )
    }

    /// The Inbox split bar and `Tab` / `Shift+Tab` cycle order: non-empty splits only, with
    /// `All` always present. The Sidebar workspace switcher and Settings keep their own
    /// unfiltered workspace lists.
    pub(crate) fn inbox_visible_splits(&self, now_ms: i64) -> Vec<InboxSplit> {
        self.sidebar_state
            .workspace_store
            .lifecycle_inbox_splits(self.inbox_state.lifecycle, now_ms)
            .into_iter()
            .filter(|split| {
                *split == InboxSplit::All || !self.compute_inbox_rows_for(split, now_ms).is_empty()
            })
            .collect()
    }

    pub(crate) fn ensure_inbox_focus_handle(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        if let Some(ref fh) = self.inbox_state.focus_handle {
            return fh.clone();
        }
        let fh = cx.focus_handle();
        self.inbox_state.focus_handle = Some(fh.clone());
        fh
    }

    pub(crate) fn focus_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.ensure_inbox_focus_handle(cx);
        window.focus(&fh, cx);
    }

    pub(crate) fn cycle_inbox_split(&mut self, reverse: bool, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::None
            || self.table_modal_state.is_open()
            || self.is_sidebar_rename_mounted()
            || self.is_sidebar_workspace_draft_mounted()
            || self.is_inbox_rename_mounted()
            || self.inbox_state.filter_focused
        {
            return;
        }
        self.inbox_state.rename = None;
        let now = now_unix_ms();
        let splits = self.inbox_visible_splits(now);
        if !splits.is_empty() {
            // Cycle strictly across the visible (non-empty) splits so `Tab` never lands on a
            // hidden `0`-count split.
            self.inbox_state.normalize_active_split(&splits);
            let len = splits.len();
            let cur = splits
                .iter()
                .position(|s| *s == self.inbox_state.active_split)
                .unwrap_or(0);
            let next = if reverse {
                (cur + len - 1) % len
            } else {
                (cur + 1) % len
            };
            self.inbox_state.active_split = splits[next].clone();
            self.inbox_state.selected_row = 0;
            cx.notify();
        }
    }

    /// Steps through armed Inbox sessions with `Alt+J` (`+1`) / `Alt+K` (`-1`).
    /// Returns `false` when stepping is disarmed (`step_index == None` or `step_order` is empty).
    pub(crate) fn step_inbox_session(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(current_idx) = self.inbox_state.step_index else {
            return false;
        };
        if self.inbox_state.step_order.is_empty() {
            return false;
        }
        let len = self.inbox_state.step_order.len() as isize;
        let current = current_idx.min(self.inbox_state.step_order.len() - 1) as isize;
        let step = delta.rem_euclid(len);
        let next = (current + step).rem_euclid(len) as usize;
        let key = self.inbox_state.step_order[next].clone();
        self.inbox_state.step_index = Some(next);
        if let Some((host, sess)) = self.host_for_session_key(&key) {
            self.open_session_on_host(host, sess, true, cx);
            return true;
        }
        false
    }

    pub(crate) fn handle_inbox_keydown(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_modal != ActiveModal::None
            || self.table_modal_state.is_open()
            || self.is_sidebar_rename_mounted()
            || self.is_sidebar_workspace_draft_mounted()
        {
            return;
        }
        if self.inbox_state.rename.is_some() && !self.is_inbox_rename_mounted() {
            self.inbox_state.rename = None;
        }
        let now = now_unix_ms();
        let splits = self.inbox_visible_splits(now);
        self.inbox_state.normalize_active_split(&splits);
        let rows = self.compute_inbox_rows(now);
        let keys: Vec<String> = rows.iter().map(|r| r.session_key.clone()).collect();
        self.inbox_state.anchor_selection(&keys);

        let outcome = self.inbox_state.handle_key(
            &ev.keystroke.key,
            ev.keystroke.key_char.as_deref(),
            ev.keystroke.modifiers,
            now,
            &splits,
            &keys,
        );

        match outcome {
            InboxKeyOutcome::Ignored => return,
            InboxKeyOutcome::Handled => {}
            InboxKeyOutcome::OpenSession(key) => {
                if let Some((host, sess)) = self.host_for_session_key(&key) {
                    self.open_session_on_host(host, sess, true, cx);
                }
            }
            InboxKeyOutcome::CloseInbox => {
                self.set_main_surface(MainSurface::Chat);
            }
            InboxKeyOutcome::MarkWaiting(key) => {
                self.mark_done_or_inbox(&key, cx);
            }
            InboxKeyOutcome::Hibernate(key) => {
                self.open_reminder_picker(crate::palette::ReminderTarget::Session(key), window, cx);
            }
            InboxKeyOutcome::UndoWaiting => {
                if let Some(key) = self.sidebar_state.workspace_store.undo_last_waiting() {
                    self.reactivate_session_key(&key, cx);
                    self.persist_workspace_store_if_enabled();
                    self.sync_workspace_to_shared(cx);
                }
            }
            InboxKeyOutcome::ToggleUnread(key) => {
                if let Some(sess) = self.find_session_by_key(&key) {
                    self.sidebar_state
                        .workspace_store
                        .toggle_session_unread(&key, &sess);
                    self.cleanup_unmounted_surface_state();
                    self.persist_workspace_store_if_enabled();
                    self.sync_workspace_to_shared(cx);
                }
            }
            InboxKeyOutcome::ToggleUnreadOnly => {
                self.toggle_unread_only(cx);
            }
            InboxKeyOutcome::StartRename(key) => {
                if self.is_session_rendered_in_inbox(&key)
                    && let Some(sess) = self.find_session_by_key(&key)
                {
                    let current = self
                        .sidebar_state
                        .workspace_store
                        .effective_title(&key, &sess.title)
                        .to_string();
                    self.sidebar_state.rename = None;
                    self.inbox_state.rename = Some(InlineRenameState::new(key, sess.id, current));
                }
            }
            InboxKeyOutcome::CommitRename { session_key, draft } => {
                self.commit_session_rename(&session_key, &draft, cx);
            }
            InboxKeyOutcome::CancelRename => {}
            InboxKeyOutcome::RefreshOrder => {
                self.refresh_inbox_order(cx);
            }
        }
        let keys = self.inbox_row_keys();
        self.inbox_state.anchor_selection(&keys);

        cx.stop_propagation();
        cx.notify();
    }
}
