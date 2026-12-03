use super::*;

impl MultibotView {
    pub(crate) fn compute_inbox_rows(&self, now_ms: i64) -> Vec<InboxRow> {
        self.inbox_display_rows_for(&self.inbox_state.active_split, now_ms)
    }

    pub(crate) fn inbox_display_rows_for(&self, split: &InboxSplit, now_ms: i64) -> Vec<InboxRow> {
        let mut rows = self.compute_inbox_rows_for(split, now_ms);
        let context = InboxOrderContext {
            lifecycle: self.inbox_state.lifecycle,
            split: split.clone(),
            filter_query: self.inbox_state.filter_query.clone(),
            unread_only: self.sidebar_state.unread_only,
        };
        let mut snapshot = self.inbox_state.order.borrow_mut();
        let selected = snapshot
            .as_ref()
            .filter(|order| order.context == context)
            .and_then(|order| order.selected_session_key.clone());
        if let Some(order) = snapshot.as_ref().filter(|order| order.context == context) {
            let positions: std::collections::HashMap<&str, usize> = order
                .keys
                .iter()
                .enumerate()
                .map(|(i, key)| (key.as_str(), i))
                .collect();
            rows.sort_by_key(|row| {
                positions
                    .get(row.session_key.as_str())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        }
        *snapshot = Some(InboxOrder {
            context,
            keys: rows.iter().map(|row| row.session_key.clone()).collect(),
            selected_session_key: selected,
        });
        rows
    }

    /// Marked Inbox rows in on-screen order. Marks on rows that left the list are skipped.
    pub(crate) fn marked_inbox_session_keys(&self) -> Vec<String> {
        if self.inbox_state.marked_keys.is_empty() {
            return Vec::new();
        }
        self.inbox_row_keys()
            .into_iter()
            .filter(|key| self.inbox_state.marked_keys.contains(key))
            .collect()
    }

    fn marked_inbox_session_keys_or(&self, focused: String) -> Vec<String> {
        let marked = self.marked_inbox_session_keys();
        if marked.is_empty() {
            vec![focused]
        } else {
            marked
        }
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

    /// The Inbox split bar and `Tab` / `Shift+Tab` cycle order: the user's split order,
    /// non-empty splits only, with `All` always present while it is on. With `All` off and
    /// every split empty, the first split that is on stays so the bar is never empty. The
    /// Sidebar workspace switcher and Settings keep their own unfiltered lists.
    pub(crate) fn inbox_visible_splits(&self, now_ms: i64) -> Vec<InboxSplit> {
        let all = self
            .sidebar_state
            .workspace_store
            .lifecycle_inbox_splits(self.inbox_state.lifecycle, now_ms);
        let splits: Vec<InboxSplit> = all
            .iter()
            .filter(|split| {
                **split == InboxSplit::All || !self.compute_inbox_rows_for(split, now_ms).is_empty()
            })
            .cloned()
            .collect();
        if splits.is_empty() {
            all.into_iter().take(1).collect()
        } else {
            splits
        }
    }

    /// Every way into the Active Inbox (`Alt+I`, the Inbox button, `Ctrl+K -> Inbox`,
    /// `Ctrl+Shift+I`) lands on the first visible split of the user's split order, row `0`,
    /// even when the Inbox is already open on a later split or another lifecycle view.
    pub(crate) fn open_inbox_first_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_lifecycle_view(SessionLifecycle::Active, window, cx);
        self.select_first_inbox_split();
    }

    /// Call after setting `inbox_state.lifecycle`: the visible splits depend on it.
    pub(crate) fn select_first_inbox_split(&mut self) {
        let first = self
            .inbox_visible_splits(now_unix_ms())
            .into_iter()
            .next()
            .unwrap_or(InboxSplit::All);
        self.inbox_state.select_split(first);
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
        self.reset_list_order(cx);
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
            self.inbox_state.clear_marks();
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
        let split_before = self.inbox_state.active_split.clone();

        let outcome = self.inbox_state.handle_key(
            &ev.keystroke.key,
            ev.keystroke.key_char.as_deref(),
            ev.keystroke.modifiers,
            now,
            &splits,
            &keys,
        );
        if self.inbox_state.active_split != split_before {
            self.inbox_state.clear_marks();
        }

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
                let keys = self.marked_inbox_session_keys_or(key);
                self.mark_done_or_inbox_batch(&keys, cx);
            }
            InboxKeyOutcome::Hibernate(key) => {
                let keys = self.marked_inbox_session_keys_or(key);
                if let Some(target) = crate::palette::ReminderTarget::sessions(keys) {
                    self.open_reminder_picker(target, window, cx);
                }
            }
            InboxKeyOutcome::UndoWaiting => {
                if let Some(key) = self.sidebar_state.workspace_store.undo_last_waiting() {
                    self.reactivate_session_key(&key, cx);
                    self.persist_workspace_store_if_enabled();
                    self.sync_workspace_to_shared(cx);
                }
            }
            InboxKeyOutcome::ToggleUnread(key) => {
                let keys = self.marked_inbox_session_keys_or(key);
                self.toggle_unread_batch(&keys, cx);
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
        }
        let keys = self.inbox_row_keys();
        self.inbox_state.anchor_selection(&keys);
        self.inbox_state.marked_keys.retain(|key| keys.contains(key));

        cx.stop_propagation();
        cx.notify();
    }
}
