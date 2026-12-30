use super::*;
use chrono::Datelike;
use gpui_kit::base::TestTextExt;

pub(crate) fn format_message_timestamp_at(
    timestamp_ms: i64,
    now: chrono::DateTime<chrono::Local>,
) -> Option<String> {
    if timestamp_ms <= 0 {
        return None;
    }
    let at = chrono::DateTime::from_timestamp_millis(timestamp_ms)?.with_timezone(&chrono::Local);
    if at.date_naive() == now.date_naive() {
        return Some(format!("Today, {}", at.format("%H:%M")));
    }
    if now.date_naive().pred_opt() == Some(at.date_naive()) {
        return Some(format!("Yesterday, {}", at.format("%H:%M")));
    }
    if at.year() == now.year() {
        Some(at.format("%b %-d, %H:%M").to_string())
    } else {
        Some(at.format("%b %-d, %Y, %H:%M").to_string())
    }
}

pub(crate) fn format_message_timestamp(timestamp_ms: i64) -> Option<String> {
    format_message_timestamp_at(timestamp_ms, chrono::Local::now())
}

pub(crate) fn clamp_chat_popover(
    position: Point<Pixels>,
    bounds: gpui_kit::Bounds<Pixels>,
    width: f32,
    height: f32,
) -> Point<Pixels> {
    Point {
        x: (position.x - bounds.origin.x)
            .clamp(px(0.0), (bounds.size.width - px(width)).max(px(0.0))),
        y: (position.y - bounds.origin.y)
            .clamp(px(0.0), (bounds.size.height - px(height)).max(px(0.0))),
    }
}

pub(super) fn chat_drag_scroll_delta(y: Pixels, bounds: gpui_kit::Bounds<Pixels>) -> Pixels {
    let zone = px(40.0).min(bounds.size.height / 2.0);
    let distance = if y < bounds.top() + zone {
        y - (bounds.top() + zone)
    } else if y > bounds.bottom() - zone {
        y - (bounds.bottom() - zone)
    } else {
        return px(0.0);
    };
    px((f32::from(distance) / 104.0).clamp(-1.0, 1.0) * 32.0)
}

impl MultibotView {
    pub(super) fn defer_drag_selection_projection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        let generation = self.chat_state.drag_generation;
        window.defer(cx, move |window, cx| {
            let position = view
                .update(cx, |this, _| {
                    let state = &mut this.chat_state;
                    if !state.drag_selecting || state.drag_generation != generation {
                        return None;
                    }
                    let bounds = state.drag_selection_viewport()?;
                    let pointer = state.drag_pointer?;
                    state.drag_projecting = true;
                    Some(Point {
                        x: pointer.x.clamp(bounds.left(), bounds.right()),
                        y: pointer.y.clamp(bounds.top(), bounds.bottom()),
                    })
                })
                .ok()
                .flatten();
            if let Some(position) = position {
                // Forward only the visible endpoint to native selection. Its own edge
                // timer must not compete with the overlay-aware chat scroll task.
                window.dispatch_event(
                    gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                let _ = view.update(cx, |this, _| this.chat_state.drag_projecting = false);
            }
        });
    }

    pub(super) fn update_drag_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.chat_state;
        let delta = state
            .drag_pointer
            .zip(state.drag_selection_viewport())
            .filter(|_| state.drag_selecting)
            .map(|(pointer, bounds)| chat_drag_scroll_delta(pointer.y, bounds))
            .unwrap_or(px(0.0));
        if delta == px(0.0) {
            state.drag_scroll_task = None;
        } else if state.drag_scroll_task.is_none() {
            state.drag_scroll_task = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(16))
                        .await;
                    if !this
                        .update_in(cx, |this, _, cx| this.tick_drag_scroll(cx))
                        .unwrap_or(false)
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn tick_drag_scroll(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &mut self.chat_state;
        let delta = state
            .drag_pointer
            .zip(state.drag_selection_viewport())
            .filter(|_| state.drag_selecting)
            .map(|(pointer, bounds)| chat_drag_scroll_delta(pointer.y, bounds))
            .unwrap_or(px(0.0));
        let mut offset = state.scroll_handle.offset();
        let previous = offset;
        offset.y = (offset.y - delta).clamp(-state.scroll_handle.max_offset().y, px(0.0));
        if delta == px(0.0) || offset == previous {
            state.drag_scroll_task = None;
            if delta < px(0.0) {
                // Held at the top: the prepended page restarts this task.
                self.load_history_near_top(cx);
            }
            return false;
        }
        state.scroll_handle.set_offset(offset);
        state
            .scroll
            .sync_position(f32::from(state.scroll_handle.max_offset().y + offset.y));
        state.drag_scroll_reproject = true;
        self.load_history_near_top(cx);
        cx.notify();
        true
    }

    pub(super) fn sync_chat_interaction_session(&mut self, cx: &mut Context<Self>) {
        let key = self.tool_chat_key();
        if self.chat_state.interaction_session_key.as_ref() != Some(&key) {
            if let Some(handle) = self.chat_state.interaction_window {
                TextSelection::clear_for_window(handle.window_id(), cx);
            }
            self.chat_state.reset_chat_interactions(key);
        }
    }

    pub(super) fn quote_snippet(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_pending_draft(window, cx);
        if text.trim().is_empty() {
            return;
        }
        let snippet = QuotedSnippet {
            id: self.chat_state.next_quote_id,
            preview: normalize_ws_collapse(&text).chars().take(32).collect(),
            full_text: text.trim().to_string(),
        };
        self.chat_state.next_quote_id += 1;
        let token = InlineToken::new(snippet.token_id(), snippet.inline_label());
        self.chat_state.quoted_snippets.push(snippet);
        self.chat_state.selection_quote_popover = None;
        self.chat_state.clear_nav_focus();
        self.chat_state.close_message_menu();
        TextSelection::clear(window, cx);
        self.inputs.prompt_input.update(cx, |input, cx| {
            input
                .replace_range_with_token(input.selected_range(), token, window, cx)
                .expect("quote token has a valid label");
            input.replace(" ", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn show_selection_quote(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = TextSelection::selected_text(window, cx);
        self.chat_state.selection_quote_popover =
            (!text.trim().is_empty()).then(|| SelectionQuotePopover {
                text,
                position: clamp_chat_popover(position, self.chat_state.panel_bounds, 156.0, 36.0),
            });
        cx.notify();
    }

    pub(super) fn render_selection_quote(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popover = self.chat_state.selection_quote_popover.as_ref()?;
        let text = popover.text.clone();
        Some(
            h_flex()
                .id("selection-quote-pill")
                .role(Role::Button)
                .test_support()
                .keep_text_selection("selection-quote-keep")
                .absolute()
                .left(popover.position.x)
                .top(popover.position.y)
                .px_3()
                .py_2()
                .gap_3()
                .items_center()
                .rounded(RADIUS_CHIP)
                .bg(theme::bg_surface())
                .border_1()
                .border_color(theme::border_subtle())
                .text_xs()
                .cursor_pointer()
                .child("Quote")
                .child(div().text_color(theme::text_muted()).child("Ctrl+L"))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.chat_state.selection_quote_popover = None;
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.quote_snippet(text.clone(), window, cx);
                    }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn is_composer_text_edit_key(ks: &Keystroke) -> bool {
        let key_l = ks.key.to_ascii_lowercase();
        if matches!(key_l.as_str(), "backspace" | "delete")
            && !ks.modifiers.alt
            && !ks.modifiers.platform
        {
            return true;
        }
        if ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && !ks.modifiers.shift
        {
            return matches!(key_l.as_str(), "v" | "x" | "z" | "y");
        }
        if !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform {
            return key_l == "space" || ks.key_char.is_some() || ks.key.chars().count() == 1;
        }
        false
    }

    pub(crate) fn sync_slash_picker_from_composer(&mut self, cx: &mut Context<Self>) {
        if self.main_surface != crate::state::MainSurface::Chat
            || self.chat_state.find_open
            || self.has_higher_priority_modal()
        {
            self.slash_picker_state.close();
            self.mention_picker_state.close();
            return;
        }
        self.sync_room_harness(cx);
        let (composer_val, caret, inside_token) = {
            let input = self.inputs.prompt_input.read(cx);
            let composer_val = input.value().to_string();
            let caret = input.cursor();
            let inside_token = input
                .tokens()
                .iter()
                .any(|s| s.range().start < caret && caret <= s.range().end);
            (composer_val, caret, inside_token)
        };
        if inside_token {
            if self.slash_picker_state.is_open() {
                self.slash_picker_state.close();
                cx.notify();
            }
            self.sync_mention_picker(cx);
            return;
        }
        if composer_val.contains('/')
            || composer_val.contains('$')
            || self.slash_picker_state.is_open()
        {
            let was_open = self.slash_picker_state.is_open();
            let prev_trigger = self.slash_picker_state.trigger.clone();
            let agent = self.active_composer_agent();
            self.slash_picker_state
                .sync_from_composer(&composer_val, caret, agent);
            if self.slash_picker_state.is_open() != was_open
                || self.slash_picker_state.trigger != prev_trigger
            {
                cx.notify();
            }
        }
        self.sync_mention_picker(cx);
    }

    pub(super) fn has_higher_priority_modal(&self) -> bool {
        self.table_modal_state.is_open() || self.active_modal != ActiveModal::None
    }

    pub(super) fn schedule_slash_picker_sync(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_state.find_open || self.has_higher_priority_modal() {
            return;
        }
        self.chat_state.slash_sync_pending = true;
        let entity = cx.entity().downgrade();
        window.defer(cx, move |_window, cx| {
            let _ = entity.update(cx, |this, cx| {
                if this.chat_state.slash_sync_pending && !this.has_higher_priority_modal() {
                    this.chat_state.slash_sync_pending = false;
                    this.sync_slash_picker_from_composer(cx);
                }
            });
        });
    }

    pub(super) fn handle_slash_picker_control_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.has_higher_priority_modal() && self.handle_mention_key(key, window, cx) {
            return true;
        }
        if !self.slash_picker_state.is_open() || self.has_higher_priority_modal() {
            return false;
        }
        match self.slash_picker_state.handle_key(key) {
            SlashKeyOutcome::Accepted(item, trigger) => {
                self.chat_state.newest_chord.reset();
                self.chat_state.slash_sync_pending = false;
                self.accept_slash_command_with_trigger(item, trigger, window, cx);
                true
            }
            SlashKeyOutcome::Moved | SlashKeyOutcome::Closed => {
                self.chat_state.newest_chord.reset();
                self.chat_state.slash_sync_pending = false;
                cx.notify();
                true
            }
            SlashKeyOutcome::Ignored => false,
        }
    }

    pub(super) fn handle_chat_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Never steal Escape from higher-priority overlays (table modal, palette, shortcuts).
        if self.has_higher_priority_modal() {
            return false;
        }
        if self.dismiss_image_viewer_menu(cx) {
            return true;
        }
        if self.chat_state.image_viewer.take().is_some() {
            cx.notify();
            return true;
        }
        if self.mention_picker_state.is_open() {
            return self.handle_mention_key("escape", window, cx);
        }
        if self.slash_picker_state.is_open() {
            return self.handle_slash_picker_control_key("escape", window, cx);
        }
        if self.chat_state.drag_selecting {
            self.chat_state.stop_drag_selection();
            TextSelection::end(window, cx);
            cx.notify();
            return true;
        }
        if self.chat_state.selection_quote_popover.take().is_some() {
            TextSelection::clear(window, cx);
            cx.notify();
            return true;
        }
        if self.chat_state.find_open {
            self.chat_state.newest_chord.reset();
            self.chat_state.slash_sync_pending = false;
            self.chat_state.close_find();
            cx.notify();
            return true;
        }
        if self.chat_state.message_action_menu_open {
            self.chat_state.newest_chord.reset();
            self.chat_state.slash_sync_pending = false;
            self.chat_state.close_message_menu();
            cx.notify();
            return true;
        }
        if self.chat_state.has_nav_focus() {
            self.chat_state.newest_chord.reset();
            self.chat_state.slash_sync_pending = false;
            self.chat_state.clear_nav_focus();
            self.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
            return true;
        }
        if self.chat_state.reply_quote.is_some() {
            self.chat_state.newest_chord.reset();
            self.chat_state.slash_sync_pending = false;
            self.chat_state.reply_quote = None;
            cx.notify();
            return true;
        }
        self.deny_active_permission(cx)
    }

    pub(super) fn handle_chat_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_state.drag_selecting && ev.keystroke.key.eq_ignore_ascii_case("escape") {
            self.chat_state.stop_drag_selection();
            TextSelection::end(window, cx);
            cx.notify();
            if !self.has_higher_priority_modal() {
                cx.stop_propagation();
                window.prevent_default();
                return;
            }
        }
        if self.has_higher_priority_modal() {
            self.chat_state.newest_chord.reset();
            let ks = &ev.keystroke;
            let is_escape = ks.key.eq_ignore_ascii_case("escape");
            let is_fn_key = ks.key.len() >= 2
                && ks.key.as_bytes()[0].eq_ignore_ascii_case(&b'f')
                && ks.key[1..].bytes().all(|b| b.is_ascii_digit());
            if !is_escape
                && !is_fn_key
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
            {
                cx.stop_propagation();
                window.prevent_default();
            }
            return;
        }
        self.sync_chat_interaction_session(cx);
        let ks = &ev.keystroke;
        if ks.modifiers.alt
            && !ks.modifiers.control
            && !ks.modifiers.platform
            && !ks.modifiers.shift
            && ks.key.eq_ignore_ascii_case("y")
            && !self.mention_picker_state.is_open()
            && !self.slash_picker_state.is_open()
            && let Some(prompt) = self.active_permission_prompt().cloned()
        {
            if !ev.is_held {
                self.respond_to_permission(&prompt, PermissionDecision::AllowOnce, cx);
            }
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        let control_only = ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && !ks.modifiers.shift;
        if control_only && ks.key.eq_ignore_ascii_case("l") {
            let text = TextSelection::selected_text(window, cx);
            if !text.trim().is_empty() {
                self.quote_snippet(text, window, cx);
                cx.stop_propagation();
                window.prevent_default();
                return;
            }
        }
        if control_only
            && ks.key.eq_ignore_ascii_case("c")
            && self.chat_state.focused_message_idx.is_some()
            && !self.chat_state.message_action_menu_open
            && TextSelection::selected_text(window, cx).is_empty()
        {
            self.execute_focused_message_action(MessageMenuAction::Copy, window, cx);
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if multibot_keys::is_inline_dictation_chord(
            ks.modifiers.control,
            ks.modifiers.shift,
            ks.modifiers.alt,
            ks.modifiers.platform,
            &ks.key,
        ) {
            if !ev.is_held {
                self.toggle_dictation(window, cx);
            }
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        let is_shift_only_g = ks.key.eq_ignore_ascii_case("g")
            && ks.modifiers.shift
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform;
        if !is_shift_only_g || self.chat_state.find_open {
            self.chat_state.newest_chord.reset();
        } else if self.main_surface == MainSurface::Chat {
            let composer_focused = self
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let now_ms = self.chat_state.chord_epoch.elapsed().as_millis() as u64;
            let jump = if composer_focused {
                let text = self.inputs.prompt_input.read(cx).value().to_string();
                self.chat_state
                    .newest_chord
                    .on_char('G', &text, now_ms, true, ev.is_held)
            } else {
                self.chat_state
                    .newest_chord
                    .on_transcript_g(now_ms, ev.is_held)
            };
            if jump {
                if composer_focused {
                    self.inputs
                        .prompt_input
                        .update(cx, |state, cx| state.set_value("", window, cx));
                }
                self.chat_state.slash_sync_pending = false;
                self.jump_to_newest(cx);
            }
            if jump || !composer_focused {
                cx.stop_propagation();
                window.prevent_default();
                return;
            }
        }
        let plain_key = !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && !ks.modifiers.shift;

        // 1. Intercept slash/skill picker control keys BEFORE Input, Tab focus cycling,
        //    or global CloseOverlay can consume them.
        if (self.slash_picker_state.is_open() || self.mention_picker_state.is_open()) && plain_key {
            let key_l = ks.key.to_ascii_lowercase();
            if matches!(
                key_l.as_str(),
                "tab" | "enter" | "up" | "down" | "pageup" | "pagedown" | "escape"
            ) && self.handle_slash_picker_control_key(&key_l, window, cx)
            {
                cx.stop_propagation();
                window.prevent_default();
                return;
            }
        }

        // 2. Intercept Escape for in-chat overlays/states BEFORE global CloseOverlay steals it,
        //    unless a higher-priority modal (table modal / palette / shortcuts) is open.
        if plain_key && ks.key.eq_ignore_ascii_case("escape") && self.handle_chat_escape(window, cx)
        {
            cx.stop_propagation();
            window.prevent_default();
            return;
        }

        // 2b. Intercept Find bar typing/navigation in capture phase BEFORE prompt_input can
        //     consume printable characters even if focus remained inside composer.
        if self.chat_state.find_open && self.handle_chat_find_key_down(ev, window, cx) {
            return;
        }

        if ks.modifiers.shift
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && self.chat_state.has_nav_focus()
            && !self.chat_state.find_open
        {
            let text = ks.key_char.clone().unwrap_or_else(|| ks.key.to_uppercase());
            if text.chars().count() == 1
                && !text.chars().any(char::is_control)
                && self.handle_empty_composer_nav_key_action(&text, window, cx)
            {
                cx.stop_propagation();
                window.prevent_default();
                return;
            }
        }
        // Holding Delete must not empty the queue: one press removes one queued message.
        if plain_key
            && ev.is_held
            && self.chat_state.focused_queued_idx.is_some()
            && ks.key.eq_ignore_ascii_case("delete")
        {
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if plain_key
            && !self.chat_state.find_open
            && !self.slash_picker_state.is_open()
            && (self.chat_state.has_nav_focus() || ks.key.eq_ignore_ascii_case("up"))
            && self.handle_empty_composer_nav_key_action(&ks.key, window, cx)
        {
            cx.stop_propagation();
            window.prevent_default();
            return;
        }

        // 3. Schedule zero-lag post-commit slash picker sync after Input commits any text edit
        //    (flushes immediately via window.defer on live OS key events/auto-repeat and via
        //    on_key_up synchronously within TestWindowExt::press).
        if Self::is_composer_text_edit_key(ks) {
            self.schedule_slash_picker_sync(window, cx);
        }
    }

    pub(crate) fn focus_chat_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self
            .chat_state
            .focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        window.focus(&fh, cx);
    }

    pub(super) fn handle_chat_find_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.chat_state.find_open {
            return false;
        }
        let ks = &ev.keystroke;
        let key_l = ks.key.to_ascii_lowercase();
        let no_cmd_mods = !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
        if !no_cmd_mods {
            return false;
        }
        let is_fn_key = ks.key.len() >= 2
            && ks.key.as_bytes()[0].eq_ignore_ascii_case(&b'f')
            && ks.key[1..].bytes().all(|b| b.is_ascii_digit());
        match key_l.as_str() {
            "escape" => {
                self.chat_state.slash_sync_pending = false;
                self.chat_state.close_find();
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                true
            }
            "enter" | "space"
                if !ks.modifiers.shift && !self.is_focused_on_mounted_known_handle(window, cx) =>
            {
                false
            }
            "enter" | "f3" => {
                self.chat_state.slash_sync_pending = false;
                let target = if ks.modifiers.shift {
                    self.chat_state.find_prev()
                } else {
                    self.chat_state.find_next()
                };
                if let Some(idx) = target {
                    self.chat_state.scroll_handle.scroll_to_item(idx);
                }
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                true
            }
            "backspace" => {
                self.chat_state.slash_sync_pending = false;
                let mut next = self.chat_state.find_query.clone();
                next.pop();
                self.chat_state.update_find_query(
                    next.clone(),
                    &self.history.messages,
                    self.show_tool_calls(),
                );
                self.scroll_to_active_find_match();
                if !next.trim().is_empty() && self.has_unloaded_older_history() {
                    self.search_active_session_history(next, cx);
                }
                cx.stop_propagation();
                window.prevent_default();
                cx.notify();
                true
            }
            _ => {
                let printable: Option<&str> = if let Some(ch) = ks.key_char.as_deref() {
                    if !ch.is_empty() && !ch.chars().any(char::is_control) {
                        Some(ch)
                    } else {
                        None
                    }
                } else if key_l == "space" {
                    Some(" ")
                } else if ks.key.chars().count() == 1 && !ks.key.chars().any(char::is_control) {
                    Some(ks.key.as_str())
                } else {
                    None
                };
                if let Some(ch) = printable {
                    self.chat_state.slash_sync_pending = false;
                    let mut next_q = self.chat_state.find_query.clone();
                    next_q.push_str(ch);
                    self.chat_state.update_find_query(
                        next_q.clone(),
                        &self.history.messages,
                        self.show_tool_calls(),
                    );
                    self.scroll_to_active_find_match();
                    if !next_q.trim().is_empty() && self.has_unloaded_older_history() {
                        self.search_active_session_history(next_q, cx);
                    }
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                    return true;
                }
                if !is_fn_key {
                    cx.stop_propagation();
                    window.prevent_default();
                    return true;
                }
                false
            }
        }
    }

    pub(crate) fn handle_chat_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_higher_priority_modal() {
            return;
        }
        let ks = &ev.keystroke;
        // Ctrl+Shift+D (strictly !alt for AltGr safety) -> copy latest code block
        if is_copy_latest_code_block_chord(ks) {
            self.chat_state.slash_sync_pending = false;
            self.copy_latest_code_block(cx);
            cx.stop_propagation();
            return;
        }

        // Ctrl+F -> open chat find
        if ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.shift
            && ks.key.eq_ignore_ascii_case("f")
        {
            self.sidebar_state.rename = None;
            self.sidebar_state.new_workspace_draft = None;
            self.chat_state.slash_sync_pending = false;
            self.slash_picker_state.close();
            self.mention_picker_state.close();
            let msgs = self.history.messages.clone();
            self.chat_state.open_find(&msgs, self.show_tool_calls());
            self.focus_chat_panel(window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Ctrl+/ -> full slash command browser
        if ks.modifiers.control && !ks.modifiers.alt && ks.key == "/" {
            self.sidebar_state.rename = None;
            self.sidebar_state.new_workspace_draft = None;
            self.chat_state.slash_sync_pending = false;
            self.chat_state.close_find();
            self.open_slash_browser(cx);
            self.inputs.prompt_input.update(cx, |state, cx| {
                state.focus(window, cx);
            });
            cx.stop_propagation();
            return;
        }

        // Ctrl+V -> image/file clipboard paste
        if ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.shift
            && ks.key.eq_ignore_ascii_case("v")
            && self.handle_paste_from_clipboard(window, cx)
        {
            self.chat_state.slash_sync_pending = false;
            cx.stop_propagation();
            return;
        }

        // Ctrl+Shift+V -> paste as plain text, without holding secrets back. A focused shell
        // takes this chord for itself before it gets here.
        if ks.modifiers.control
            && !ks.modifiers.alt
            && ks.modifiers.shift
            && ks.key.eq_ignore_ascii_case("v")
            && self.paste_plain_text(window, cx)
        {
            self.chat_state.slash_sync_pending = false;
            cx.stop_propagation();
            return;
        }

        // Font zoom: Ctrl++ / Ctrl+= / Ctrl+- / Ctrl+0
        if ks.modifiers.control && !ks.modifiers.alt {
            match ks.key.as_str() {
                "+" | "=" => {
                    self.chat_state.slash_sync_pending = false;
                    self.zoom_chat_font(1, cx);
                    cx.stop_propagation();
                    return;
                }
                "-" => {
                    self.chat_state.slash_sync_pending = false;
                    self.zoom_chat_font(-1, cx);
                    cx.stop_propagation();
                    return;
                }
                "0" => {
                    self.chat_state.slash_sync_pending = false;
                    self.reset_chat_font(cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        // Active slash picker keyboard routing (fallback if not already handled in capture phase)
        if self.slash_picker_state.is_open()
            && !ks.modifiers.shift
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
        {
            match self.slash_picker_state.handle_key(&ks.key) {
                SlashKeyOutcome::Accepted(item, trigger) => {
                    self.chat_state.slash_sync_pending = false;
                    self.accept_slash_command_with_trigger(item, trigger, window, cx);
                    cx.stop_propagation();
                    return;
                }
                SlashKeyOutcome::Moved | SlashKeyOutcome::Closed => {
                    self.chat_state.slash_sync_pending = false;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                SlashKeyOutcome::Ignored => {}
            }
        }

        // Active find bar navigation & live query typing (delegate to shared handler so capture
        // and bubble never diverge, including Tab-focused Find bar button Enter/Space activation)
        if self.chat_state.find_open {
            let _ = self.handle_chat_find_key_down(ev, window, cx);
            return;
        }

        // End -> jump to newest
        if !ks.modifiers.control && !ks.modifiers.alt && ks.key.eq_ignore_ascii_case("end") {
            let composer_val = self.inputs.prompt_input.read(cx).value().to_string();
            if composer_val.is_empty() {
                self.chat_state.slash_sync_pending = false;
                self.jump_to_newest(cx);
                self.inputs
                    .prompt_input
                    .update(cx, |input, cx| input.focus(window, cx));
                cx.stop_propagation();
                return;
            }
        }

        // Empty-composer Up/Down/Enter/Delete/Esc message navigation
        if !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.shift
            && self.handle_empty_composer_nav_key_action(&ks.key, window, cx)
        {
            cx.stop_propagation();
        }
    }

    pub(super) fn scroll_to_active_find_match(&mut self) {
        if let Some(idx) = self
            .chat_state
            .find_matches
            .get(self.chat_state.find_current)
            .copied()
        {
            self.chat_state.scroll_handle.scroll_to_item(idx);
        }
    }

    /// Whether `Up` in the composer leaves it: nothing typed, or the caret at the very start.
    fn composer_empty_for_nav(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        let input = self.inputs.prompt_input.read(cx);
        input.value().is_empty()
            || (input.focus_handle(cx).is_focused(window) && input.selected_range() == (0..0))
    }

    fn visible_message_count(&self) -> usize {
        project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            self.show_tool_calls(),
        )
        .len()
    }

    /// Keeps the queued row selection on its message while the queue changes under it, and drops
    /// it once the tray no longer owns the keyboard. Returns `true` when the selected message is
    /// still queued; `false` with a selection left means it moved to a neighbouring row.
    pub(crate) fn reconcile_queued_focus(&mut self, window: &Window, cx: &gpui_kit::App) -> bool {
        let Some(idx) = self.chat_state.focused_queued_idx else {
            return false;
        };
        let composer_focused = self
            .inputs
            .prompt_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let items = self.active_queued_tray_items();
        if items.is_empty()
            || composer_focused
            || self.main_surface != MainSurface::Chat
            || self.active_modal != ActiveModal::None
            || self.table_modal_state.is_open()
            || self.chat_state.find_open
        {
            self.chat_state.clear_queued_focus();
            return false;
        }
        let kept = items
            .iter()
            .position(|item| self.chat_state.focused_queued_id.as_deref() == Some(item.id()));
        let next = kept.unwrap_or_else(|| idx.min(items.len() - 1));
        self.chat_state.focused_queued_idx = Some(next);
        self.chat_state.focused_queued_id = Some(items[next].id().to_string());
        kept.is_some()
    }

    fn focused_queued_item(&self) -> Option<QueuedTrayItem> {
        self.active_queued_tray_items()
            .into_iter()
            .nth(self.chat_state.focused_queued_idx?)
    }

    /// Selects row `idx` of the tray, or the last row when the tray is shorter. Returns `false`
    /// when nothing is queued.
    fn focus_queued_row(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let items = self.active_queued_tray_items();
        let Some(last) = items.len().checked_sub(1) else {
            return false;
        };
        let idx = idx.min(last);
        self.chat_state.focused_message_idx = None;
        self.chat_state.focused_queued_idx = Some(idx);
        self.chat_state.focused_queued_id = Some(items[idx].id().to_string());
        // The tray's header is its first child.
        self.chat_state.queue_scroll_handle.scroll_to_item(idx + 1);
        self.focus_chat_panel(window, cx);
        cx.notify();
        true
    }

    fn leave_queued_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_state.clear_queued_focus();
        self.inputs
            .prompt_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn force_send_focused_queued(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.focused_queued_item() {
            Some(QueuedTrayItem::Server(row)) => {
                self.force_send_server_queued_prompt(&row.message_id);
            }
            Some(QueuedTrayItem::Local(entry)) => self.force_send_queued_entry(&entry.id, cx),
            None => {}
        }
        self.leave_queued_tray(window, cx);
    }

    /// Keyboard navigation of the queued messages tray, which sits between the composer and the
    /// last chat message. Returns `false` for keys it leaves to message navigation.
    fn handle_queued_nav_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let row_kept = self.reconcile_queued_focus(window, cx);
        let key_l = key.to_ascii_lowercase();
        let Some(idx) = self.chat_state.focused_queued_idx else {
            if self.chat_state.message_action_menu_open {
                return false;
            }
            return match (key_l.as_str(), self.chat_state.focused_message_idx) {
                ("up", None) if self.composer_empty_for_nav(window, cx) => {
                    self.focus_queued_row(usize::MAX, window, cx)
                }
                ("down", Some(message)) if message + 1 >= self.visible_message_count() => {
                    self.focus_queued_row(0, window, cx)
                }
                _ => false,
            };
        };
        match key_l.as_str() {
            "up" if idx > 0 => {
                self.focus_queued_row(idx - 1, window, cx);
            }
            "up" => match self.visible_message_count().checked_sub(1) {
                Some(last) => {
                    self.chat_state.clear_queued_focus();
                    self.chat_state.focused_message_idx = Some(last);
                    self.chat_state.scroll_handle.scroll_to_item(last);
                    self.focus_chat_panel(window, cx);
                    cx.notify();
                }
                None => self.leave_queued_tray(window, cx),
            },
            "down" if idx + 1 < self.active_queued_tray_items().len() => {
                self.focus_queued_row(idx + 1, window, cx);
            }
            "down" | "escape" => self.leave_queued_tray(window, cx),
            // The selected message was just delivered. Show the new selection before acting on it.
            "enter" | "delete" if !row_kept => cx.notify(),
            "enter" => {
                match self.focused_queued_item() {
                    Some(QueuedTrayItem::Server(row)) => {
                        self.edit_server_queued_prompt(&row.message_id, window, cx);
                    }
                    Some(QueuedTrayItem::Local(entry)) => {
                        self.edit_queued_entry(&entry.id, window, cx);
                    }
                    None => {}
                }
                self.leave_queued_tray(window, cx);
            }
            "delete" => {
                match self.focused_queued_item() {
                    // This row stays until the daemon confirms; reconciling then moves the
                    // selection on.
                    Some(QueuedTrayItem::Server(row)) => {
                        self.cancel_server_queued_prompt(&row.message_id);
                    }
                    Some(QueuedTrayItem::Local(entry)) => {
                        self.remove_queued_entry(&entry.id);
                    }
                    None => {}
                }
                if !self.focus_queued_row(idx, window, cx) {
                    self.leave_queued_tray(window, cx);
                }
            }
            _ if key.chars().count() == 1 || key_l == "space" => {
                self.leave_queued_tray(window, cx);
                let text = if key_l == "space" { " " } else { key };
                self.inputs
                    .prompt_input
                    .update(cx, |input, cx| input.replace(text, window, cx));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn handle_empty_composer_nav_key_action(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.handle_queued_nav_key(key, window, cx) {
            return true;
        }
        let composer_empty = self.composer_empty_for_nav(window, cx);
        let visible = project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            self.show_tool_calls(),
        );
        let focused_meta = self
            .chat_state
            .focused_message_idx
            .and_then(|i| visible.get(i))
            .map(|v| {
                let tool_only = v.message.text.trim().is_empty()
                    && !v.message.blocks.is_empty()
                    && v.message
                        .blocks
                        .iter()
                        .all(|b| matches!(b, MessageBlock::ToolUse { .. }));
                let waiting = self.chat_state.failed_sends.contains_key(&v.message.id)
                    || self.outbox.outbox_msg_map.contains_key(&v.message.id);
                (
                    v.original_index,
                    v.message.id.clone(),
                    message_visible_text(v.message),
                    tool_only,
                    waiting,
                    self.can_rewind_message(v.message, waiting),
                )
            });
        let (is_tool_only, is_waiting, can_rewind) = focused_meta
            .as_ref()
            .map(|(_, _, _, t, w, r)| (*t, *w, *r))
            .unwrap_or((false, false, false));

        let selected = self.chat_state.context_menu_selected_text.clone();
        let outcome = self.chat_state.handle_message_nav_key(
            key,
            composer_empty,
            visible.len(),
            is_tool_only,
            is_waiting,
            can_rewind,
        );
        match outcome {
            MessageNavOutcome::Ignored => false,
            MessageNavOutcome::FocusMoved(Some(vis_idx)) => {
                self.chat_state.scroll_handle.scroll_to_item(vis_idx);
                self.focus_chat_panel(window, cx);
                cx.notify();
                true
            }
            MessageNavOutcome::ReturnedToComposer => {
                self.inputs.prompt_input.update(cx, |input, cx| {
                    input.focus(window, cx);
                    if key.chars().count() == 1 || key == "space" {
                        input.replace(if key == "space" { " " } else { key }, window, cx);
                    }
                });
                cx.notify();
                true
            }
            MessageNavOutcome::FocusMoved(None)
            | MessageNavOutcome::MenuOpened(_)
            | MessageNavOutcome::MenuSelectionMoved(_)
            | MessageNavOutcome::DismissedQuote => {
                cx.notify();
                true
            }
            MessageNavOutcome::CancelWaiting(_) => {
                if let Some((orig_idx, msg_id, _, _, _, _)) = focused_meta {
                    self.chat_state.failed_sends.remove(&msg_id);
                    self.cancel_outbox_message(&msg_id);
                    if orig_idx < self.history.messages.len() {
                        self.history.messages.remove(orig_idx);
                    }
                }
                cx.notify();
                true
            }
            MessageNavOutcome::ExecuteAction { action, .. } => {
                if let Some((orig_idx, msg_id, msg_text, _, _, _)) = focused_meta {
                    self.chat_state.context_menu_selected_text = selected;
                    self.execute_message_action(orig_idx, msg_id, msg_text, action, window, cx);
                }
                true
            }
        }
    }

    fn execute_message_action(
        &mut self,
        orig_idx: usize,
        msg_id: String,
        msg_text: String,
        action: MessageMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self
            .chat_state
            .context_menu_selected_text
            .take()
            .or_else(|| {
                let selected = TextSelection::selected_text(window, cx);
                (!selected.trim().is_empty()).then_some(selected)
            });
        self.chat_state.close_message_menu();
        match action {
            MessageMenuAction::Reply => {
                self.set_reply_quote(msg_id, selected.unwrap_or(msg_text).trim().to_string(), cx);
                self.chat_state.clear_nav_focus();
                self.inputs
                    .prompt_input
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            MessageMenuAction::Copy => {
                let (text, notice) = match selected {
                    Some(selected) => (selected.trim().to_string(), "Copied selection."),
                    None => (msg_text, "Copied message."),
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.notice = Some(notice.into());
                cx.notify();
            }
            MessageMenuAction::Quote => {
                self.quote_snippet(selected.unwrap_or(msg_text), window, cx);
            }
            MessageMenuAction::React(emoji) => {
                self.toggle_local_reaction(&msg_id, &msg_text, emoji, cx);
            }
            MessageMenuAction::EditWaiting => {
                let outbox_text = self.outbox.outbox_msg_map.get(&msg_id).and_then(|entry_id| {
                    let shared = self.outbox.shared_chat_outbox.lock().ok();
                    let outbox = shared
                        .as_ref()
                        .map(|shared| &shared.outbox)
                        .unwrap_or(&self.outbox.chat_outbox);
                    outbox
                        .entries
                        .iter()
                        .find(|entry| &entry.id == entry_id)
                        .map(|entry| entry.text.clone())
                });
                let text = [
                    self.chat_state
                        .failed_sends
                        .get(&msg_id)
                        .map(|failed| failed.text.clone()),
                    outbox_text,
                ]
                .into_iter()
                .flatten()
                .find(|text| !text.trim().is_empty())
                .unwrap_or(msg_text);
                self.chat_state.failed_sends.remove(&msg_id);
                self.cancel_outbox_message(&msg_id);
                if orig_idx < self.history.messages.len() {
                    self.history.messages.remove(orig_idx);
                }
                let draft = self.inputs.prompt_input.read(cx).value().to_string();
                let next = if draft.is_empty() {
                    text
                } else {
                    format!("{text}\n\n{draft}")
                };
                self.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value(next, window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            }
            MessageMenuAction::CancelWaiting => {
                self.chat_state.failed_sends.remove(&msg_id);
                self.cancel_outbox_message(&msg_id);
                if orig_idx < self.history.messages.len() {
                    self.history.messages.remove(orig_idx);
                }
                cx.notify();
            }
            MessageMenuAction::Rewind => {
                let Some(session) = self
                    .selection
                    .selected_session
                    .as_ref()
                    .filter(|session| session.agent.supports_rewind())
                else {
                    return;
                };
                let request = ClientRequest::RewindSession {
                    session_id: session.id.clone(),
                    agent: session.agent,
                    source_path: session.source_path.clone(),
                    message_id: msg_id,
                };
                let Some(tx) = self.active_session_tx() else {
                    self.notice = Some("Not connected, so the chat was not rewound.".into());
                    cx.notify();
                    return;
                };
                let _ = tx.send(request);
                self.chat_state.clear_nav_focus();
                self.notice = Some("Rewinding chat…".into());
                cx.notify();
            }
        }
    }

    /// `Rewind here` applies to a sent message the transcript already holds, in a chat whose
    /// harness can roll back to before it.
    fn can_rewind_message(&self, message: &ChatMessage, waiting: bool) -> bool {
        !waiting
            && message.role == MessageRole::User
            && self
                .selection
                .selected_session
                .as_ref()
                .is_some_and(|session| session.agent.supports_rewind())
            && !self
                .history
                .pending_sent_messages
                .values()
                .flatten()
                .any(|sent| sent.message.id == message.id)
    }

    pub(crate) fn execute_focused_message_action(
        &mut self,
        action: MessageMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let visible = project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            self.show_tool_calls(),
        );
        let Some(message) = self
            .chat_state
            .focused_message_idx
            .or_else(|| visible.len().checked_sub(1))
            .and_then(|index| visible.get(index))
        else {
            return;
        };
        let (index, id, text) = (
            message.original_index,
            message.message.id.clone(),
            message_visible_text(message.message),
        );
        self.execute_message_action(index, id, text, action, window, cx);
    }

    pub(super) fn render_message_action_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.chat_state.message_action_menu_open {
            return None;
        }
        let visible = project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            self.show_tool_calls(),
        );
        let message = self
            .chat_state
            .focused_message_idx
            .and_then(|index| visible.get(index))?;
        let waiting = self
            .chat_state
            .failed_sends
            .contains_key(&message.message.id)
            || self.outbox.outbox_msg_map.contains_key(&message.message.id);
        let can_rewind = self.can_rewind_message(message.message, waiting);
        let mut reactions = h_flex().gap_2().p_1();
        for (index, emoji) in ReactionEmoji::all().into_iter().enumerate() {
            reactions = reactions.child(
                div()
                    .id(format!("message-react-{index}"))
                    .role(Role::Button)
                    .test_support()
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_CHIP)
                    .cursor_pointer()
                    .bg(
                        if self.chat_state.reaction_picker_open
                            && self.chat_state.message_action_index == index
                        {
                            theme::bg_active_row()
                        } else {
                            theme::bg_surface()
                        },
                    )
                    .hover(|style| style.bg(theme::bg_hover()))
                    .child(emoji.glyph())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.execute_focused_message_action(
                                MessageMenuAction::React(emoji),
                                window,
                                cx,
                            );
                            this.chat_state.leave_message_menu();
                            cx.notify();
                        }),
                    ),
            );
        }
        let mut menu = v_flex()
            .id("message-context-menu")
            .test_support()
            .w(px(224.0).min(self.chat_state.panel_bounds.size.width))
            .max_h(self.chat_state.panel_bounds.size.height)
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .rounded(theme::RADIUS_MODAL)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.chat_state.leave_message_menu();
                cx.notify();
            }))
            .child(reactions);
        if !self.chat_state.reaction_picker_open
            && let Some((download_path, download_name)) =
                self.chat_state.context_menu_download.clone()
        {
            menu = menu.child(
                h_flex()
                    .id("message-action-download-image")
                    .role(Role::Button)
                    .test_support()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .rounded(RADIUS_ROW)
                    .cursor_pointer()
                    .bg(theme::bg_surface())
                    .hover(|style| style.bg(theme::bg_hover()))
                    .child(lucide_icon(icons::DOWNLOAD, 14.0))
                    .child("Download image")
                    .test_text("Download image")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.chat_state.leave_message_menu();
                            this.prompt_download_gallery_item(
                                download_path.clone(),
                                download_name.clone(),
                                cx,
                            );
                            cx.notify();
                        }),
                    ),
            );
        }
        if !self.chat_state.reaction_picker_open {
            for (action, label, icon) in [
                (MessageMenuAction::Reply, "Reply", icons::CORNER_DOWN_LEFT),
                (MessageMenuAction::Copy, "Copy", icons::COPY),
                (MessageMenuAction::Quote, "Quote", icons::CORNER_DOWN_LEFT),
                (MessageMenuAction::EditWaiting, "Edit message", icons::PENCIL),
                (MessageMenuAction::CancelWaiting, "Cancel waiting", icons::X),
                (MessageMenuAction::Rewind, "Rewind here", icons::ROTATE_CCW),
            ] {
                let Some(index) =
                    ChatViewState::menu_actions_for_message(false, waiting, can_rewind)
                        .iter()
                        .position(|candidate| *candidate == action)
                else {
                    continue;
                };
                menu = menu.child(
                    h_flex()
                        .id(format!("message-action-{index}"))
                        .role(Role::Button)
                        .test_support()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .rounded(RADIUS_ROW)
                        .cursor_pointer()
                        .bg(if self.chat_state.message_action_index == index {
                            theme::bg_active_row()
                        } else {
                            theme::bg_surface()
                        })
                        .hover(|style| style.bg(theme::bg_hover()))
                        .child(lucide_icon(icon, 14.0))
                        .child(label)
                        .test_text(label)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.execute_focused_message_action(action, window, cx);
                                this.chat_state.leave_message_menu();
                                cx.notify();
                            }),
                        ),
                );
            }
        }
        if !self.chat_state.reaction_picker_open
            && let Some(posted) = message
                .message
                .timestamp_ms
                .and_then(format_message_timestamp)
        {
            menu = menu.child(
                h_flex()
                    .id("message-context-timestamp")
                    .test_support()
                    .mt_1()
                    .pt_2()
                    .px_3()
                    .pb_1()
                    .gap_1p5()
                    .items_center()
                    .border_t_1()
                    .border_color(theme::border_subtle())
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(lucide_icon(icons::CLOCK, 12.0))
                    .child(posted.clone())
                    .test_text(posted),
            );
        }
        let position = self.chat_state.message_context_position.unwrap_or_else(|| {
            let bounds = self.chat_state.panel_bounds;
            clamp_chat_popover(bounds.center(), bounds, 224.0, 72.0)
        });
        Some(
            div()
                .id("message-action-menu")
                .test_support()
                .absolute()
                .left(position.x)
                .top(position.y)
                .child(menu)
                .into_any_element(),
        )
    }

    pub(crate) fn render_find_bar(
        &self,
        column_max_w: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.chat_state.find_open {
            return None;
        }
        let counter = if self.chat_state.find_matches.is_empty() {
            "0 matches".to_string()
        } else {
            format!(
                "{} / {}",
                self.chat_state.find_current + 1,
                self.chat_state.find_matches.len()
            )
        };
        Some(
            div()
                .id("chat-find-bar-container")
                .test_support()
                .w_full()
                .when(!self.settings.shell_fullscreen, |el| {
                    el.max_w(px(column_max_w))
                })
                .mx_auto()
                .px_4()
                .pt_1()
                .child(
                    h_flex()
                        .id("chat-find-bar")
                        .w_full()
                        .px_3()
                        .py_1p5()
                        .justify_between()
                        .items_center()
                        .rounded(RADIUS_ROW)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_secondary())
                                .child(format!(
                                    "Find: {} ({counter})",
                                    if self.chat_state.find_query.is_empty() {
                                        "type query…"
                                    } else {
                                        self.chat_state.find_query.as_str()
                                    }
                                )),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("chat-find-prev")
                                        .xsmall()
                                        .icon(lucide_icon(icons::CHEVRON_UP, 14.0))
                                        .accessibility_label("Previous match")
                                        .tooltip("Previous match · Shift+Enter")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(idx) = this.chat_state.find_prev() {
                                                this.chat_state.scroll_handle.scroll_to_item(idx);
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("chat-find-next")
                                        .xsmall()
                                        .icon(lucide_icon(icons::CHEVRON_DOWN, 14.0))
                                        .accessibility_label("Next match")
                                        .tooltip("Next match · Enter")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(idx) = this.chat_state.find_next() {
                                                this.chat_state.scroll_handle.scroll_to_item(idx);
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("chat-find-close")
                                        .xsmall()
                                        .icon(lucide_icon(icons::X, 12.0))
                                        .accessibility_label("Close find bar")
                                        .tooltip(crate::icons::shortcut_tooltip(
                                            "Close search",
                                            "system.escape",
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.chat_state.close_find();
                                            this.focus_active_surface_default(window, cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
