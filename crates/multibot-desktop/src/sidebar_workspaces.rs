use super::*;
use crate::state::SharedAppStore;
use gpui_kit::AppContext;
use multibot_core::workspaces::{DEFAULT_WORKSPACE_ID, PinScope, WorkspaceError};

impl MultibotView {
    /// Loads persisted `workspaces.json` and `palette-stats.json` (called by M6 startup wiring).
    pub(crate) fn load_persisted_workspace_state(&mut self, cx: &mut Context<Self>) {
        self.sidebar_state.workspace_store = cx.global::<SharedAppStore>().workspace_store.clone();
        self.sidebar_state.recents_collapsed =
            self.sidebar_state.workspace_store.recents_section_collapsed;
        self.sidebar_state.persist_to_disk = true;
        self.refresh_favicon_paths(cx);
        self.palette_state.stats = multibot_core::workspaces::PaletteStats::load();
        self.palette_state.persist_to_disk = true;
        cx.notify();
    }

    pub(crate) fn persist_workspace_store_if_enabled(&self) {
        if self.sidebar_state.persist_to_disk {
            #[cfg(test)]
            if let Some(path) = &self.sidebar_state.workspace_path_override {
                let _ = self.sidebar_state.workspace_store.save_to(path);
                return;
            }
            let _ = crate::workspace_persistence::save(&self.sidebar_state.workspace_store);
        }
    }

    pub(crate) fn commit_group_rename(
        &mut self,
        group_id: &str,
        draft: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        match self
            .sidebar_state
            .workspace_store
            .rename_session_group(group_id, draft)
        {
            Ok(()) => {
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
                cx.notify();
                true
            }
            Err(err) => {
                self.notice = Some(match err {
                    WorkspaceError::EmptyName => "Group name cannot be empty.".into(),
                    _ => "That group no longer exists.".into(),
                });
                cx.notify();
                false
            }
        }
    }

    pub(crate) fn start_group_rename(
        &mut self,
        group_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .sidebar_state
            .workspace_store
            .groups
            .iter()
            .find(|group| group.id == group_id)
            .map(|group| group.name.clone())
        else {
            return;
        };
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(name, window, cx);
            input
        });
        cx.subscribe_in(&input, window, |this, input, event, _, cx| {
            if !matches!(event, InputEvent::Blur)
                || !this
                    .sidebar_state
                    .group_rename
                    .as_ref()
                    .is_some_and(|rename| &rename.input == input)
            {
                return;
            }
            let rename = this.sidebar_state.group_rename.take().unwrap();
            let draft = input.read(cx).value().to_string();
            if !draft.trim().is_empty() {
                this.commit_group_rename(&rename.group_id, &draft, cx);
            }
            cx.notify();
        })
        .detach();
        self.sidebar_state.rename = None;
        self.inbox_state.rename = None;
        self.sidebar_state.group_rename = Some(GroupRenameState {
            group_id,
            input: input.clone(),
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn sidebar_neighbor_after_removal(
        &self,
        key: &str,
        direction: ReorderDirection,
    ) -> Option<String> {
        let order = self.active_ctrl_digit_order();
        let index = order.iter().position(|candidate| candidate == key)?;
        let above = index.checked_sub(1).and_then(|i| order.get(i));
        let below = order.get(index + 1);
        match direction {
            ReorderDirection::Up => above.or(below),
            ReorderDirection::Down => below.or(above),
        }
        .cloned()
    }

    pub(crate) fn open_session_with_tracking(
        &mut self,
        session: SessionSummary,
        from_inbox: bool,
        cx: &mut Context<Self>,
    ) {
        let host = self.host_for_summary(&session);
        self.open_session_on_host(host, session, from_inbox, cx);
    }

    pub(crate) fn open_session_on_host(
        &mut self,
        host: String,
        session: SessionSummary,
        from_inbox: bool,
        cx: &mut Context<Self>,
    ) {
        let next_key = canonical_session_key(&host, session.agent, &session.id);
        self.capture_smart_section_for_selection(&next_key, &session);
        let unread_visit = self.track_sidebar_open(&next_key, &session);

        if !from_inbox {
            self.inbox_state.step_index = None;
            self.inbox_state.step_order.clear();
        }
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        self.select_session_on_host(host, session, cx);
        self.chat_state.scroll.open_visit(unread_visit);
        if !self.history.messages.is_empty() {
            self.chat_state
                .scroll
                .history_loaded(&self.history.messages, true);
        }
    }

    /// Remembers the smart section `session_key` is shown in, so its row stays there while it is
    /// open. Call it before anything marks the chat read or viewed. Calling it again for the
    /// same open chat keeps the section it was opened from.
    pub(crate) fn capture_smart_section_for_selection(
        &mut self,
        session_key: &str,
        summary: &SessionSummary,
    ) {
        let config = self.settings.all_sidebar_smart_sections_config();
        let state = &mut self.sidebar_state;
        if !config.applies_to(
            &state.active_workspace_id,
            state.active_workspace_view,
            state.unread_only,
        ) {
            state.pinned_smart_section = None;
            return;
        }
        let store = &state.workspace_store;
        let section = config.section_for(
            store.is_session_unread(session_key, summary),
            summary.active_proactive().is_some(),
            store.is_session_idle_sleeping(session_key, summary, now_unix_ms()),
        );
        // A chat that turned unread again already moved up, so it is held there instead.
        if section != SmartSection::Unread
            && state
                .pinned_smart_section
                .as_ref()
                .is_some_and(|(key, _)| key == session_key)
        {
            return;
        }
        // Holding a chat inside a collapsed section would hide the chat the user just opened.
        let hold = matches!(section, SmartSection::Unread | SmartSection::Idle)
            && !store.is_smart_section_collapsed(section);
        state.pinned_smart_section = hold.then(|| (session_key.to_string(), section));
    }

    /// Remembers the chat or room on screen as `previous_session_key`, the row Ctrl+K
    /// focuses first, before the main column leaves it for `next_key` (`None` for a draft).
    /// An item Ctrl+K would hide (done, snoozed, archived) keeps the earlier one instead.
    pub(crate) fn remember_departed_item(&mut self, next_key: Option<&str>) {
        let Some(departed) = self.active_sidebar_item_key() else {
            return;
        };
        if next_key == Some(departed.as_str()) {
            return;
        }
        let eligible = self.find_sidebar_item(&departed).is_some_and(|summary| {
            self.sidebar_state
                .workspace_store
                .recent_session_workspace_name(&departed, &summary, now_unix_ms())
                .is_some()
        });
        if eligible {
            self.sidebar_state.previous_session_key = Some(departed);
        }
    }

    /// Puts `key` on top of Ctrl+K's recents without marking it read, for switches the user
    /// did not aim at one row (a newly created room).
    pub(crate) fn record_view_keeping_unread(&mut self, key: &str, cx: &mut Context<Self>) {
        self.sidebar_state
            .workspace_store
            .record_session_view(key, now_unix_ms());
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
    }

    /// Bookkeeping for opening a chat or a room: per-workspace memory, following its
    /// workspace, recents and read state. Returns the pre-open unread snapshot.
    pub(crate) fn track_sidebar_open(
        &mut self,
        next_key: &str,
        summary: &SessionSummary,
    ) -> UnreadVisit {
        // Remember this item under its current scope and its own workspace, then
        // follow it when it lives outside the sidebar scope on screen.
        for ws_id in [
            self.sidebar_state.active_workspace_id.clone(),
            self.sidebar_state
                .workspace_store
                .effective_workspace_id(next_key),
        ] {
            self.sidebar_state
                .last_selected_session_by_workspace
                .insert(ws_id, next_key.to_string());
        }
        self.follow_session_workspace(next_key);

        let unread_visit = self.unread_visit_for(next_key, summary);
        let now = now_unix_ms();
        let store = &mut self.sidebar_state.workspace_store;
        // Opening a chat whose reminder fired answers it.
        if store.reminder_due(next_key, now) {
            store.set_reminder(next_key, None, None);
        }
        store.record_session_view(next_key, now);
        store.mark_session_read(next_key, summary);
        unread_visit
    }

    /// Wakes timed workspace hibernations that are due and clears reminders older builds
    /// left behind after such a wake, then saves and syncs when anything changed.
    pub(crate) fn wake_due_workspaces_now(&mut self, cx: &mut Context<Self>) -> bool {
        let now = now_unix_ms();
        let store = &mut self.sidebar_state.workspace_store;
        let woke = !store.wake_due_workspaces(now).is_empty();
        let cleared = store.clear_stale_workspace_wake_reminders(now) > 0;
        let changed = woke || cleared;
        if changed {
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
        }
        changed
    }

    /// Snapshots the read boundary of an unread chat before anything marks it read, so the
    /// `New` divider can sit on the first message after it once history arrives.
    pub(crate) fn unread_visit_for(&self, key: &str, session: &SessionSummary) -> UnreadVisit {
        let store = &self.sidebar_state.workspace_store;
        if store.is_session_unread(key, session) {
            UnreadVisit::Unread {
                previous_boundary: store.unread_boundaries.get(key).cloned(),
            }
        } else {
            UnreadVisit::Read
        }
    }

    /// Switches the sidebar to the workspace a session belongs to when the user opens
    /// a session that the current scope does not show.
    pub(crate) fn follow_session_workspace(&mut self, session_key: &str) {
        let target_ws = self
            .sidebar_state
            .workspace_store
            .effective_workspace_id(session_key);
        // Peeking at a chat must not wake a workspace hibernated until woken.
        if self
            .sidebar_state
            .workspace_store
            .is_workspace_hibernated_indefinitely(&target_ws)
        {
            return;
        }
        let in_frequent = self
            .sidebar_state
            .frozen_frequent_order
            .as_ref()
            .is_some_and(|order| order.iter().any(|key| key == session_key))
            || (!self.sidebar_state.unread_only
                && self
                    .frequent_ranked_order()
                    .iter()
                    .any(|key| key == session_key));
        let starred = self
            .sidebar_state
            .workspace_store
            .favorites
            .contains(session_key);
        let proactive = self
            .find_session_by_key(session_key)
            .is_some_and(|session| session.active_proactive().is_some());
        let visible = match self.sidebar_state.active_workspace_id.as_str() {
            // `All` and `Starred` are smart filters: their `Frequent`, `Favorites` and
            // `Proactive` views still show sessions from every workspace, so opening one keeps
            // the sidebar where it is.
            ALL_WORKSPACES_ID => match self.sidebar_state.active_workspace_view {
                WorkspaceView::All => true,
                WorkspaceView::Frequent => in_frequent,
                WorkspaceView::Favorites => starred,
                WorkspaceView::Proactive => proactive,
            },
            STARRED_WORKSPACE_ID => starred,
            _ => {
                self.sidebar_state.active_workspace_id == target_ws
                    && match self.sidebar_state.active_workspace_view {
                        WorkspaceView::All => true,
                        WorkspaceView::Frequent => in_frequent,
                        WorkspaceView::Favorites => starred,
                        WorkspaceView::Proactive => proactive,
                    }
            }
        };
        if visible {
            return;
        }
        self.sidebar_state.active_workspace_id = target_ws.clone();
        self.sidebar_state.active_workspace_view = WorkspaceView::All;
        self.sidebar_state.frozen_frequent_order = None;
        self.sidebar_state
            .workspace_store
            .wake_workspace(&target_ws);
        self.sidebar_state
            .last_selected_session_by_workspace
            .insert(target_ws, session_key.to_string());
    }

    /// Archives a real workspace and lands the sidebar on the next visible workspace
    /// (or `All`) when the archived one was on screen.
    pub(crate) fn archive_workspace_by_id(&mut self, ws_id: &str, cx: &mut Context<Self>) -> bool {
        if !self
            .sidebar_state
            .workspace_store
            .is_real_workspace_id(ws_id)
        {
            return false;
        }
        if self
            .sidebar_state
            .workspace_store
            .archive_workspace(ws_id)
            .is_err()
        {
            return false;
        }
        if self.sidebar_state.active_workspace_id == ws_id {
            let next = self
                .sidebar_state
                .workspace_store
                .visible_workspaces(now_unix_ms())
                .first()
                .map(|w| w.id.clone())
                .unwrap_or_else(|| ALL_WORKSPACES_ID.to_string());
            self.switch_to_workspace_and_select(next, WorkspaceView::All, cx);
        }
        self.sidebar_state
            .last_selected_session_by_workspace
            .remove(ws_id);
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
        true
    }

    /// Restores an archived workspace and opens it.
    pub(crate) fn restore_workspace_by_id(&mut self, ws_id: &str, cx: &mut Context<Self>) -> bool {
        if self
            .sidebar_state
            .workspace_store
            .restore_workspace(ws_id)
            .is_err()
        {
            return false;
        }
        self.sidebar_state.workspace_store.wake_workspace(ws_id);
        self.switch_to_workspace_and_select(ws_id.to_string(), WorkspaceView::All, cx);
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        true
    }

    /// Deletes a real workspace, moving every chat it held into the `General` bucket.
    pub(crate) fn delete_workspace_by_id(&mut self, ws_id: &str, cx: &mut Context<Self>) -> bool {
        let store = &self.sidebar_state.workspace_store;
        if !store.is_real_workspace_id(ws_id) {
            return false;
        }
        // General is the landing bucket, so it must exist before the delete moves chats.
        let store = &mut self.sidebar_state.workspace_store;
        store.ensure_general_workspace();
        if store
            .delete_workspace(ws_id, Some(DEFAULT_WORKSPACE_ID))
            .is_err()
        {
            return false;
        }
        let active = self.sidebar_state.active_workspace_id.clone();
        if active == ws_id {
            self.switch_to_workspace_and_select(
                DEFAULT_WORKSPACE_ID.to_string(),
                WorkspaceView::All,
                cx,
            );
        }
        self.sidebar_state
            .last_selected_session_by_workspace
            .remove(ws_id);
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
        true
    }

    pub(crate) fn toggle_active_favorite(&mut self, cx: &mut Context<Self>) {
        self.reset_list_order(cx);
        if let Some(key) = self.active_sidebar_item_key() {
            self.sidebar_state.workspace_store.toggle_favorite(&key);
            self.cleanup_unmounted_surface_state();
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_unread_only(&mut self, cx: &mut Context<Self>) {
        self.reset_list_order(cx);
        self.sidebar_state.unread_only = !self.sidebar_state.unread_only;
        self.sidebar_state.pinned_smart_section = None;
        self.sidebar_state.rename = None;
        self.inbox_state.rename = None;
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    /// Snapshot of the ranked `Frequent` order for the active scope, taken when the
    /// user enters `Frequent` so a click cannot re-sort a row out from under the cursor.
    pub(crate) fn frequent_ranked_order(&self) -> Vec<String> {
        let inputs = self.navigable_session_inputs();
        self.sidebar_state
            .workspace_store
            .compute_sidebar_layout_in_scope(
                &self.sidebar_state.active_workspace_id,
                WorkspaceView::Frequent,
                &inputs,
                self.sidebar_state.unread_only,
                None,
                None,
                self.settings.show_sidebar_groups,
                self.settings.all_sidebar_smart_sections_config(),
                None,
                now_unix_ms(),
            )
            .ctrl_digit_order
    }

    /// Single entry point for every workspace switch: updates the scope, resets the
    /// avoided state, then restores the session the user last had open there (or the
    /// first visible one on a first visit).
    pub(crate) fn switch_to_workspace_and_select(
        &mut self,
        ws_id: String,
        view: WorkspaceView,
        cx: &mut Context<Self>,
    ) {
        self.reset_list_order(cx);
        self.sidebar_state.active_workspace_id = ws_id.clone();
        self.sidebar_state.active_workspace_view = view;
        self.sidebar_state.pinned_smart_section = None;
        self.sidebar_state.rename = None;
        self.sidebar_state.new_workspace_draft = None;
        self.sidebar_state.frozen_frequent_order = if view == WorkspaceView::Frequent {
            Some(self.frequent_ranked_order())
        } else {
            None
        };
        self.cleanup_unmounted_surface_state();
        self.restore_workspace_session(&ws_id, cx);
        cx.notify();
    }

    /// Opens the remembered session for `ws_id`, or the first visible one. Keeps the
    /// current selection when it already belongs to the scope.
    fn restore_workspace_session(&mut self, ws_id: &str, cx: &mut Context<Self>) {
        let order = self.active_ctrl_digit_order();
        if order.is_empty() {
            return;
        }
        if self
            .active_sidebar_item_key()
            .is_some_and(|key| order.contains(&key))
        {
            return;
        }
        let remembered = self
            .sidebar_state
            .last_selected_session_by_workspace
            .get(ws_id)
            .filter(|key| order.iter().any(|k| k == *key))
            .cloned();
        let Some(key) = remembered.or_else(|| order.first().cloned()) else {
            return;
        };
        // Recents move now, but `Frequent` waits for the dwell so passing through a
        // workspace does not rank its auto-selected session.
        self.sidebar_state
            .workspace_store
            .record_recent_view_only(&key, now_unix_ms());
        if let Some(item) = self.room_sidebar_item(&key).cloned() {
            self.open_room(item.host, item.summary.id, cx);
        } else if let Some((host, session)) = self.host_for_session_key(&key) {
            self.select_session_on_host(host, session, cx);
        }
        self.schedule_frequent_dwell(key, cx);
    }

    pub(crate) fn switch_workspace_digit(&mut self, digit: u8, cx: &mut Context<Self>) {
        let woke = self.wake_due_workspaces_now(cx);
        if let Some(ws_id) = self
            .sidebar_state
            .workspace_store
            .resolve_alt_digit(digit, now_unix_ms())
        {
            self.switch_to_workspace_and_select(ws_id, WorkspaceView::All, cx);
        } else if woke {
            self.cleanup_unmounted_surface_state();
            cx.notify();
        }
    }

    pub(crate) fn cycle_workspace(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.wake_due_workspaces_now(cx);
        let next = self.sidebar_state.workspace_store.cycle_workspace_id(
            &self.sidebar_state.active_workspace_id,
            delta,
            now_unix_ms(),
        );
        self.switch_to_workspace_and_select(next, WorkspaceView::All, cx);
    }

    pub(crate) fn set_workspace_view(&mut self, view: WorkspaceView, cx: &mut Context<Self>) {
        self.reset_list_order(cx);
        self.sidebar_state.active_workspace_view = view;
        self.sidebar_state.pinned_smart_section = None;
        self.sidebar_state.rename = None;
        self.sidebar_state.frozen_frequent_order = if view == WorkspaceView::Frequent {
            Some(self.frequent_ranked_order())
        } else {
            None
        };
        self.cleanup_unmounted_surface_state();
        cx.notify();
    }

    pub(crate) fn reorder_active_session(
        &mut self,
        direction: ReorderDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        self.reset_list_order(cx);
        let Some(key) = self.active_sidebar_item_key() else {
            return false;
        };
        let ws_id = self.sidebar_state.active_workspace_id.clone();
        let now = now_unix_ms();
        // The store borrows mutably below, so the row list is copied out first.
        let owned: Vec<_> = self
            .navigable_session_inputs()
            .into_iter()
            .map(|input| (input.key, input.host.to_string(), input.summary.clone()))
            .collect();
        let inputs: Vec<_> = owned
            .iter()
            .map(|(key, host, summary)| SessionInput {
                key: key.clone(),
                host,
                summary,
            })
            .collect();
        let moved = self.sidebar_state.workspace_store.reorder_session(
            &ws_id,
            &key,
            direction,
            &inputs,
            self.settings.show_sidebar_groups,
            now,
        );
        if moved {
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
            cx.notify();
        }
        moved
    }

    pub(super) fn drop_sidebar_session(
        &mut self,
        session_key: &str,
        group_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        // Smart sections follow live state, so a drop there must not touch saved groups or pins.
        if self
            .settings
            .all_sidebar_smart_sections_config()
            .applies_to(
                &self.sidebar_state.active_workspace_id,
                self.sidebar_state.active_workspace_view,
                self.sidebar_state.unread_only,
            )
        {
            return;
        }
        self.reset_list_order(cx);
        if self.find_sidebar_item(session_key).is_none() {
            return;
        }
        // Dragging a pin out of `All` only unpins it there; its workspace group and pin stay.
        if self.sidebar_state.active_workspace_id == ALL_WORKSPACES_ID
            && self
                .sidebar_state
                .workspace_store
                .is_pinned(session_key, PinScope::All)
        {
            self.sidebar_state
                .workspace_store
                .toggle_pin(session_key, PinScope::All);
            self.cleanup_unmounted_surface_state();
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
            cx.notify();
            return;
        }
        let ws_id = if self.sidebar_state.active_workspace_id == ALL_WORKSPACES_ID {
            self.sidebar_state
                .workspace_store
                .effective_workspace_id(session_key)
        } else {
            self.sidebar_state.active_workspace_id.clone()
        };
        let store = &mut self.sidebar_state.workspace_store;
        if let Some(gid) = group_id
            && !store
                .groups
                .iter()
                .any(|g| g.id == gid && g.workspace_id == ws_id)
        {
            return;
        }
        let current_group = store.session_meta.get(session_key).and_then(|meta| {
            if ws_id == STARRED_WORKSPACE_ID {
                meta.starred_group_id.as_deref()
            } else {
                meta.group_id.as_deref()
            }
        });
        let in_starred = ws_id == STARRED_WORKSPACE_ID;
        let scope = PinScope::for_workspace_id(&ws_id);
        let pinned = store.is_pinned(session_key, scope);
        if current_group == group_id && !pinned {
            return;
        }
        if !self.settings.show_sidebar_groups {
            // Dropping on Recents only unpins: the hidden group must survive.
            if !pinned {
                return;
            }
            store.toggle_pin(session_key, scope);
        } else if in_starred {
            // Starred membership has a separate toggle command and must not alter normal groups.
            if current_group != group_id {
                if current_group.is_some() {
                    store.toggle_group_for_session(session_key, &ws_id, None, "");
                }
                if let Some(gid) = group_id {
                    store.toggle_group_for_session(session_key, &ws_id, Some(gid), "");
                }
            }
            if pinned {
                store.toggle_pin(session_key, scope);
            }
        } else if !store.assign_session_group(session_key, group_id) {
            return;
        }
        self.sidebar_state.rename = None;
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    /// Drops a dragged section header onto another section header in the same scope.
    pub(super) fn drop_sidebar_group(
        &mut self,
        source_group_id: &str,
        target_group_id: &str,
        cx: &mut Context<Self>,
    ) {
        if !self
            .sidebar_state
            .workspace_store
            .move_session_group_to(source_group_id, target_group_id)
        {
            return;
        }
        self.reset_list_order(cx);
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    pub(super) fn toggle_smart_section(&mut self, section_id: &str, cx: &mut Context<Self>) {
        self.sidebar_state
            .workspace_store
            .toggle_smart_section_collapsed(section_id);
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    /// Tells the user why a group command does nothing while groups are hidden.
    pub(crate) fn notice_if_groups_hidden(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings.show_sidebar_groups {
            return false;
        }
        self.notice = Some("Sidebar groups are turned off in Settings.".into());
        cx.notify();
        true
    }

    /// `Ctrl+G`: collapses or expands the active session's group (no-op if ungrouped).
    pub(crate) fn toggle_active_group(&mut self, cx: &mut Context<Self>) {
        if self.notice_if_groups_hidden(cx) {
            return;
        }
        let Some(key) = self.active_sidebar_item_key() else {
            return;
        };
        let ws_id = if self.sidebar_state.active_workspace_id == ALL_WORKSPACES_ID {
            self.sidebar_state
                .workspace_store
                .effective_workspace_id(&key)
        } else {
            self.sidebar_state.active_workspace_id.clone()
        };
        if self
            .sidebar_state
            .workspace_store
            .toggle_session_group_collapsed(&key, &ws_id)
            .is_some()
        {
            self.sidebar_state.rename = None;
            self.cleanup_unmounted_surface_state();
            self.persist_workspace_store_if_enabled();
            self.sync_workspace_to_shared(cx);
            cx.notify();
        }
    }

    pub(crate) fn set_workspace_snooze(
        &mut self,
        ws_id: &str,
        until_ms: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(until) = until_ms {
            match self
                .sidebar_state
                .workspace_store
                .snooze_workspace(ws_id, until, now_unix_ms())
            {
                Ok(next) => self.leave_hidden_workspace(ws_id, next, cx),
                Err(error) => {
                    self.notice = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        } else {
            self.sidebar_state.workspace_store.wake_workspace(ws_id);
        }
        self.workspace_visibility_changed(cx);
    }

    /// Hibernates a real workspace and every chat in it. `until_ms` `None` keeps them
    /// hidden until the user wakes the workspace.
    pub(crate) fn hibernate_workspace_by_id(
        &mut self,
        ws_id: &str,
        until_ms: Option<i64>,
        wake_on_reply: bool,
        cx: &mut Context<Self>,
    ) {
        // The store borrows mutably below, so the session list is copied out first.
        let owned: Vec<_> = self
            .session_inputs()
            .into_iter()
            .map(|input| (input.key, input.host.to_string(), input.summary.clone()))
            .collect();
        let inputs: Vec<_> = owned
            .iter()
            .map(|(key, host, summary)| SessionInput {
                key: key.clone(),
                host,
                summary,
            })
            .collect();
        match self.sidebar_state.workspace_store.hibernate_workspace(
            ws_id,
            &inputs,
            until_ms,
            wake_on_reply,
            now_unix_ms(),
        ) {
            Ok(next) => self.leave_hidden_workspace(ws_id, next, cx),
            Err(error) => {
                self.notice = Some(error.to_string());
                cx.notify();
                return;
            }
        }
        self.workspace_visibility_changed(cx);
    }

    /// Wakes a workspace and returns every hibernated chat in it to the Inbox.
    pub(crate) fn wake_workspace_by_id(&mut self, ws_id: &str, cx: &mut Context<Self>) -> usize {
        let woken = self
            .sidebar_state
            .workspace_store
            .wake_hibernated_workspace(ws_id)
            .unwrap_or(0);
        self.workspace_visibility_changed(cx);
        woken
    }

    /// Moves the sidebar and the open chat off a workspace that just went out of sight.
    fn leave_hidden_workspace(&mut self, ws_id: &str, next: Option<String>, cx: &mut Context<Self>) {
        if self.sidebar_state.active_workspace_id == ws_id {
            self.sidebar_state.active_workspace_id = next.unwrap_or_else(|| ALL_WORKSPACES_ID.into());
        }
        let advance = self.main_surface == MainSurface::Chat
            && self.selection.selected_session.as_ref().is_some_and(|s| {
                self.sidebar_state
                    .workspace_store
                    .effective_workspace_id(&self.session_key_for(s))
                    == ws_id
            });
        if advance {
            let next = self.active_ctrl_digit_order().into_iter().find(|key| {
                self.sidebar_state
                    .workspace_store
                    .effective_workspace_id(key)
                    != ws_id
            });
            if let Some((host, session)) = next.and_then(|key| self.host_for_session_key(&key)) {
                self.select_session_on_host(host, session, cx);
            } else {
                self.clear_active_session_view(cx);
            }
        }
    }

    fn workspace_visibility_changed(&mut self, cx: &mut Context<Self>) {
        self.sidebar_state.rename = None;
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }
}
