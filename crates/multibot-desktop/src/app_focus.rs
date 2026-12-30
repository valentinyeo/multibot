use super::*;

/// Compact fingerprint of all conditional UI subtrees that can mount/unmount focusable
/// elements (including opaque `Button` internal `FocusHandle`s). When this signature changes
/// between rendered frames while focus is not on a currently-mounted known handle,
/// `MultibotView::render` restores focus via `focus_active_surface_default`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FocusLayoutSignature {
    pub(super) main_surface: MainSurface,
    pub(super) active_modal: ActiveModal,
    pub(super) sidebar_mode: SidebarMode,
    pub(super) table_modal_open: bool,
    pub(super) find_open: bool,
    pub(super) update_card_kind: u8,
    pub(super) selected_session_id: Option<String>,
    pub(super) slash_picker_open: bool,
    pub(super) rename_active: bool,
    pub(super) sidebar_workspace_draft_active: bool,
    pub(super) reply_quote_active: bool,
    pub(super) has_pending_attachments: bool,
    pub(super) pending_secret_count: usize,
    pub(super) message_action_menu_open: bool,
    pub(super) focused_message_idx: Option<usize>,
    pub(super) focused_queued_idx: Option<usize>,
    pub(super) message_count: usize,
    pub(super) answered_question_count: usize,
    pub(super) gpu_adapter_count: usize,
    pub(super) terminal_open: bool,
}

impl MultibotView {
    /// Computes the current conditional-subtree visibility signature for structural focus recovery.
    pub(super) fn focus_layout_signature(&self) -> FocusLayoutSignature {
        let update_card_visible = self.update_ui.is_card_visible(
            self.settings.sidebar_mode,
            self.sidebar_state.is_shown(),
            self.settings.dismissed_update_version.as_deref(),
        );
        let update_card_kind = if !update_card_visible {
            0
        } else {
            match &self.update_ui.state {
                UpdateState::Available(_) | UpdateState::ReadyToRestart(_) => 1,
                UpdateState::Downloading { .. } => 2,
                UpdateState::Verifying { .. } | UpdateState::Applying { .. } => 3,
                UpdateState::Error {
                    retryable: false, ..
                } => 4,
                UpdateState::Error {
                    retryable: true, ..
                } => 5,
                UpdateState::Idle | UpdateState::Checking | UpdateState::UpToDate => 0,
            }
        };
        let answered_question_count = self.chat_state.answered_prompts.len()
            + self
                .chat_state
                .answered_questions
                .values()
                .map(HashSet::len)
                .sum::<usize>();
        FocusLayoutSignature {
            main_surface: self.main_surface,
            active_modal: self.active_modal,
            sidebar_mode: self.sidebar_state.mode,
            table_modal_open: self.table_modal_state.is_open(),
            find_open: self.main_surface == MainSurface::Chat && self.chat_state.find_open,
            update_card_kind,
            selected_session_id: self
                .selection
                .selected_session
                .as_ref()
                .map(|s| s.id.clone()),
            slash_picker_open: self.main_surface == MainSurface::Chat
                && (self.slash_picker_state.is_open() || self.mention_picker_state.is_open()),
            rename_active: self.is_sidebar_rename_mounted()
                || self.is_inbox_rename_mounted()
                || self.sidebar_state.group_rename.is_some(),
            sidebar_workspace_draft_active: self.is_sidebar_workspace_draft_mounted(),
            reply_quote_active: self.main_surface == MainSurface::Chat
                && self.chat_state.reply_quote.is_some(),
            has_pending_attachments: self.main_surface == MainSurface::Chat
                && !self.chat_state.pending_attachments.is_empty(),
            pending_secret_count: self.chat_state.pending_secrets.len(),
            message_action_menu_open: self.main_surface == MainSurface::Chat
                && self.chat_state.message_action_menu_open,
            focused_message_idx: if self.main_surface == MainSurface::Chat {
                self.chat_state.focused_message_idx
            } else {
                None
            },
            focused_queued_idx: if self.main_surface == MainSurface::Chat {
                self.chat_state.focused_queued_idx
            } else {
                None
            },
            message_count: self.history.messages.len(),
            answered_question_count,
            gpu_adapter_count: self.gpu_report.discovered.len(),
            terminal_open: self.terminal.is_open(),
        }
    }

    /// The text fields on the Settings Hosts tab.
    pub(crate) fn host_settings_input_focused(&self, window: &Window, cx: &App) -> bool {
        [&self.inputs.host_input, &self.inputs.local_projects_dir_input]
            .into_iter()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Whether nothing on the Chat surface has a claim on the keyboard ahead of the session's
    /// own input: no modal, overlay, message navigation, inline edit, drag or Computer View.
    fn chat_surface_owns_keyboard(&self) -> bool {
        self.main_surface == MainSurface::Chat
            && self.active_modal == ActiveModal::None
            && !self.table_modal_state.is_open()
            && !self.chat_state.find_open
            && !self.chat_state.has_nav_focus()
            && !self.chat_state.message_action_menu_open
            && self.chat_state.image_viewer.is_none()
            && !self.chat_state.drag_armed
            && !self.chat_state.drag_selecting
            && self.sidebar_state.rename.is_none()
            && self.sidebar_state.group_rename.is_none()
            && self.sidebar_state.new_workspace_draft.is_none()
            && !self.computer.is_open()
    }

    /// The chat composer focus invariant: while this returns `true`, `prompt_input` must be
    /// focused. A Shell session has no composer, and the terminal grid and a permission deny
    /// note keep the keyboard while the user types in them.
    ///
    /// Only GPUI focus is covered. Restoring it never moves Win32 focus, so a docked Chrome
    /// pane that holds the keyboard keeps it.
    pub(crate) fn should_enforce_chat_composer_focus(&self, window: &Window, cx: &App) -> bool {
        let composer_mounted = self.rooms.open.is_some()
            || self
                .selection
                .selected_session
                .as_ref()
                .map_or(self.chat_state.draft_session.is_some(), |session| {
                    session.agent != AgentKind::Shell
                });
        // The room panel mounts neither the terminal pane nor the permission card.
        let typing_elsewhere = self.rooms.open.is_none()
            && ((self.terminal.is_open()
                && self
                    .terminal
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
                || self.deny_note_focused(window, cx));
        window.is_window_active()
            && self.chat_surface_owns_keyboard()
            && composer_mounted
            && !typing_elsewhere
    }

    /// Focuses the composer and restarts its cursor blink.
    pub(crate) fn focus_chat_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_focused = self.chat_composer_focused(window, cx);
        // Ctrl+C prefers the composer's own selection. When the user has just selected chat text,
        // an older draft selection must not win, nor be replaced by the next keystroke.
        let drop_draft_selection =
            !was_focused && gpui_kit::base::TextSelection::has_selection(window, cx);
        self.inputs.prompt_input.update(cx, |input, cx| {
            if drop_draft_selection && !input.selected_range().is_empty() {
                let caret = input.cursor();
                input.set_selected_range(caret..caret, cx);
            }
            input.focus(window, cx);
        });
    }

    fn chat_composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.inputs
            .prompt_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    /// Moves focus back to the composer when the invariant is broken; otherwise does nothing.
    pub(crate) fn enforce_chat_composer_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chat_composer_focused(window, cx)
            && self.should_enforce_chat_composer_focus(window, cx)
        {
            self.focus_chat_composer(window, cx);
        }
    }

    /// Applies an explicit focus request (session switch, room open, Computer View close). The
    /// request waits while something else owns the keyboard. It also covers Shell sessions and
    /// background windows, which the composer invariant does not.
    pub(super) fn apply_pending_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.pending_focus_input && self.chat_surface_owns_keyboard() {
            self.focus.pending_focus_input = false;
            self.focus_active_surface_default(window, cx);
        }
    }

    /// Returns `true` when focus is currently on one of the known view-owned `FocusHandle`s
    /// whose subtree is mounted in the current render state.
    pub(crate) fn is_focused_on_mounted_known_handle(&self, window: &Window, cx: &App) -> bool {
        self.focus.root_focus_handle.is_focused(window)
            || (self.is_group_rename_mounted()
                && self
                    .sidebar_state
                    .group_rename
                    .as_ref()
                    .is_some_and(|rename| {
                        rename.input.read(cx).focus_handle(cx).is_focused(window)
                    }))
            || (self.active_modal == ActiveModal::Palette
                && self
                    .inputs
                    .palette_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
            || (self.active_modal == ActiveModal::Shortcuts
                && self
                    .inputs
                    .shortcuts_search_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
            || (self.active_modal == ActiveModal::RoomEditor
                && (self
                    .rooms
                    .name_input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
                    || self
                        .rooms
                        .search_input
                        .as_ref()
                        .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))))
            || (self.table_modal_state.is_open()
                && self
                    .table_modal_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
            || (self.main_surface == MainSurface::Inbox
                && self
                    .inbox_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
            || (self.main_surface == MainSurface::Chat
                && (self
                    .chat_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window))
                    || self
                        .inputs
                        .prompt_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)))
            || (self.main_surface == MainSurface::Chat
                && self.rooms.open.is_none()
                && self.deny_note_focused(window, cx))
            // The room panel does not mount the terminal pane.
            || (self.main_surface == MainSurface::Chat
                && self.rooms.open.is_none()
                && self.terminal.is_open()
                && self
                    .terminal
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
            || (self.main_surface == MainSurface::Settings
                && self.focus.settings_focus_handle.is_focused(window))
            || (self.main_surface == MainSurface::Settings
                && self.settings_tab == crate::settings::SettingsTab::Hosts
                && self.host_settings_input_focused(window, cx))
            || (self.settings_workspace_inputs_mounted()
                && self.settings_workspace_input_focused(window, cx))
            || (self.is_sidebar_inline_edit_mounted()
                && !self.has_mounted_chat_overlay()
                && self
                    .sidebar_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
    }

    /// Restores focus to the active surface's default mounted `FocusHandle`:
    /// - `table_modal_state.focus_handle` if the expanded table modal is open
    /// - `palette_input` if the Command Palette modal is open
    /// - `shortcuts_search_input` if the Shortcuts modal is open
    /// - `prompt_input` for chat sessions, or the native input for shell sessions
    /// - `chat_state.focus_handle` (`#chat-panel-root`) if on `MainSurface::Chat` with no modal
    ///   open and Chat Find or Message Navigation / Action Menu is active
    /// - `sidebar_state.focus_handle` if no modal/chat overlay is active and an Open-sidebar
    ///   inline rename or new-workspace draft is visibly mounted
    /// - `inbox_state.focus_handle` if on `MainSurface::Inbox` with no modal open
    /// - `root_focus_handle` otherwise
    pub(crate) fn focus_active_surface_default(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.table_modal_state.is_open() {
            self.focus_table_modal(window, cx);
        } else if self.active_modal == ActiveModal::Palette {
            self.inputs.palette_input.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        } else if self.active_modal == ActiveModal::Shortcuts {
            self.shell_host.focus_parent();
            self.inputs
                .shortcuts_search_input
                .update(cx, |state, cx| state.focus(window, cx));
        } else if self.active_modal == ActiveModal::RoomEditor {
            // Keep whichever editor field already has focus, so returning to the window while
            // typing in the checklist search does not jump back to the room name field.
            let search_focused = self
                .rooms
                .search_input
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
            let input = if search_focused {
                self.rooms.search_input.as_ref()
            } else {
                self.rooms.name_input.as_ref()
            };
            if let Some(input) = input {
                self.shell_host.focus_parent();
                input.update(cx, |state, cx| state.focus(window, cx));
            }
        } else if self.active_modal == ActiveModal::None
            && self.is_group_rename_mounted()
            && let Some(rename) = &self.sidebar_state.group_rename
        {
            rename.input.update(cx, |input, cx| input.focus(window, cx));
        } else if self.active_modal == ActiveModal::None
            && self.main_surface == MainSurface::Settings
        {
            window.focus(&self.focus.settings_focus_handle, cx);
        } else if self.active_modal == ActiveModal::None
            && self.main_surface == MainSurface::Chat
            && (self.slash_picker_state.is_open() || self.mention_picker_state.is_open())
        {
            self.inputs.prompt_input.update(cx, |state, cx| {
                state.focus(window, cx);
            });
        } else if self.active_modal == ActiveModal::None
            && self.main_surface == MainSurface::Chat
            && (self.chat_state.find_open
                || self.chat_state.message_action_menu_open
                || self.chat_state.has_nav_focus())
        {
            self.focus_chat_panel(window, cx);
        } else if self.active_modal == ActiveModal::None
            && !self.has_mounted_chat_overlay()
            && self.is_sidebar_inline_edit_mounted()
        {
            self.focus_sidebar(window, cx);
        } else if self.main_surface == MainSurface::Inbox && self.active_modal == ActiveModal::None
        {
            self.focus_inbox(window, cx);
        } else if self.main_surface == MainSurface::Chat && self.active_modal == ActiveModal::None {
            if let Some(open) = self.computer.open() {
                self.shell_host.focus_parent();
                open.url_input
                    .update(cx, |state, cx| state.focus(window, cx));
            } else if self.chat_state.draft_session.is_some() || self.rooms.open.is_some() {
                self.inputs
                    .prompt_input
                    .update(cx, |state, cx| state.focus(window, cx));
            } else if let Some(session) = &self.selection.selected_session {
                if session.agent == AgentKind::Shell {
                    let host = self.active_session_host().to_string();
                    let session_id = session.id.clone();
                    self.focus_chat_panel(window, cx);
                    self.shell_host.focus_session(&host, &session_id);
                } else {
                    self.shell_host.focus_parent();
                    self.inputs
                        .prompt_input
                        .update(cx, |state, cx| state.focus(window, cx));
                }
            } else {
                window.focus(&self.focus.root_focus_handle, cx);
            }
        } else {
            window.focus(&self.focus.root_focus_handle, cx);
        }
    }

    /// Returns `true` when focus is currently stranded on a child `FocusHandle` whose subtree
    /// is unmounted in the current state (which would otherwise cause GPUI to fall back to
    /// `gpui_base::Root` above `#multibot-root`, breaking all global shortcuts).
    pub(super) fn has_focused_unmounted_child(&self, window: &Window, cx: &Context<Self>) -> bool {
        (!self.is_group_rename_mounted()
            && self
                .sidebar_state
                .group_rename
                .as_ref()
                .is_some_and(|rename| rename.input.read(cx).focus_handle(cx).is_focused(window)))
            || (self.active_modal != ActiveModal::Shortcuts
                && self
                    .inputs
                    .shortcuts_search_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
            || (self.active_modal != ActiveModal::Palette
                && self
                    .inputs
                    .palette_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
            || (self.active_modal != ActiveModal::RoomEditor
                && (self
                    .rooms
                    .name_input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
                    || self
                        .rooms
                        .search_input
                        .as_ref()
                        .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))))
            || (!self.table_modal_state.is_open()
                && self
                    .table_modal_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
            || (self.main_surface != MainSurface::Inbox
                && self
                    .inbox_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
            || (self.main_surface != MainSurface::Chat
                && (self
                    .chat_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window))
                    || self
                        .inputs
                        .prompt_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)))
            || (self.main_surface != MainSurface::Settings
                && self.focus.settings_focus_handle.is_focused(window))
            || ((self.main_surface != MainSurface::Settings
                || self.settings_tab != crate::settings::SettingsTab::Hosts)
                && self.host_settings_input_focused(window, cx))
            || (!self.settings_workspace_inputs_mounted()
                && self.settings_workspace_input_focused(window, cx))
            || ((self.sidebar_state.mode != SidebarMode::Open || !self.sidebar_rendered())
                && self
                    .sidebar_state
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
            || (!self.terminal.is_open()
                && self
                    .terminal
                    .focus_handle
                    .as_ref()
                    .is_some_and(|fh| fh.is_focused(window)))
    }
}
