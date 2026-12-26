use super::*;

fn rgb_to_hsla(rgb: Rgb) -> gpui_kit::Hsla {
    gpui_kit::rgb(((rgb.r as u32) << 16) | ((rgb.g as u32) << 8) | rgb.b as u32).into()
}

/// Default terminal ink is white; it follows the themed ink so Day never paints white on paper.
fn terminal_text_color(fg: Rgb) -> gpui_kit::Hsla {
    if fg == TERMINAL_FG {
        crate::theme::text_primary()
    } else {
        rgb_to_hsla(fg)
    }
}

impl crate::app::MultibotView {
    /// `Alt+C` / `Ctrl+K → Toggle Terminal`: opens the pane (spawning the PTY) or closes it
    /// (dropping the PTY, its child and its reader thread).
    pub(crate) fn toggle_terminal_pane(&mut self, cx: &mut Context<Self>) {
        if self.terminal.is_open() {
            self.close_terminal_pane(cx);
        } else {
            self.open_terminal_pane(cx);
        }
        cx.notify();
    }

    pub(crate) fn open_terminal_pane(&mut self, cx: &mut Context<Self>) {
        if self.terminal.is_open() {
            self.terminal.ensure_focus_handle(cx);
            return;
        }
        // The pane docks under the chat column, so opening it from the Inbox brings the
        // chat surface back rather than spawning an invisible shell.
        if self.main_surface == crate::state::MainSurface::Inbox {
            self.set_main_surface(crate::state::MainSurface::Chat);
        }
        self.terminal.error = None;
        self.terminal.ensure_focus_handle(cx);
        self.start_terminal_wake_pump(cx);
        self.spawn_terminal_for_active_session(cx);
    }

    pub(crate) fn close_terminal_pane(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.terminal.session.take() {
            session.request_reader_stop();
            drop(session);
        }
        self.terminal.screen = None;
        self.terminal.error = None;
        self.reset_terminal_wake_pump();
        cx.notify();
    }

    /// Builds and spawns the transport for whatever the active session points at.
    pub(crate) fn spawn_terminal_for_active_session(&mut self, cx: &mut Context<Self>) {
        let host_label = self.active_session_host().to_string();
        let cwd = self
            .selection
            .selected_session
            .as_ref()
            .and_then(|session| session.cwd.clone());
        let hosts = self.settings.ssh_hosts.clone();
        let (target, host_config) = resolve_terminal_transport(&hosts, &host_label, cwd.as_deref());
        let size = self.terminal.size;

        // Headless tests swap in a stub transport so the suite never assumes a real
        // shell or a reachable SSH host; production resolves the real command.
        #[cfg(test)]
        let stubbed = self.terminal.command_override.clone();
        #[cfg(not(test))]
        let stubbed: Option<TerminalCommand> = None;

        let command = match stubbed
            .map(Ok)
            .unwrap_or_else(|| TerminalCommand::for_target(host_config.as_ref(), cwd.as_deref()))
        {
            Ok(command) => command,
            Err(error) => {
                self.terminal.error = Some(format!("Could not start terminal: {error}"));
                cx.notify();
                return;
            }
        };
        let result =
            TerminalSession::spawn_command(target, command, size, self.terminal.wake_tx.clone());
        self.finish_terminal_spawn(result, cx);
    }

    fn finish_terminal_spawn(&mut self, result: Result<TerminalSession>, cx: &mut Context<Self>) {
        match result {
            Ok(session) => {
                self.terminal.screen = Some(session.snapshot());
                self.terminal.session = Some(session);
                self.terminal.error = None;
            }
            Err(error) => {
                self.terminal.session = None;
                self.terminal.screen = None;
                self.terminal.error = Some(format!(
                    "Could not start terminal: {error}. Press Reconnect to try again."
                ));
            }
        }
        cx.notify();
    }

    /// Re-runs the spawn with a clean grid, keeping the pane open.
    pub(crate) fn reconnect_terminal_pane(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.terminal.session.as_mut() {
            session.request_reader_stop();
        }
        if let Some(session) = self.terminal.session.take() {
            drop(session);
        }
        self.terminal.screen = None;
        self.terminal.error = None;
        self.spawn_terminal_for_active_session(cx);
    }

    pub(crate) fn clear_terminal_pane(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.terminal.session.as_mut() {
            session.clear();
            self.terminal.screen = Some(session.snapshot());
            cx.notify();
        }
    }

    /// Refreshes the cached screen snapshot from the emulator (called on renders that
    /// follow a PTY wake-up, and by tests).
    pub(crate) fn refresh_terminal_screen(&mut self) {
        if let Some(session) = self.terminal.session.as_ref() {
            self.terminal.screen = Some(session.snapshot());
        }
    }

    /// Handles a keystroke while the grid has focus. Returns `true` when consumed.
    pub(crate) fn handle_terminal_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Modals own the keyboard; the grid only takes keys on the bare chat surface.
        if self.terminal.session.is_none() || self.active_modal != crate::state::ActiveModal::None {
            return false;
        }
        // Only intercept keys while the grid itself holds focus, so the composer keeps
        // every printable key when the pane is merely visible.
        let focused = self
            .terminal
            .focus_handle
            .as_ref()
            .is_some_and(|handle| handle.is_focused(window));
        if !focused {
            return false;
        }
        // Paste is the one chord the pane keeps for itself: Cmd+V on macOS, Ctrl+V (with or
        // without Shift) elsewhere. Everything else goes to the PTY.
        if is_paste_key(ev) {
            self.paste_into_terminal(cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        let Some(bytes) = encode_key(ev) else {
            return false;
        };
        if let Some(session) = self.terminal.session.as_mut() {
            session.write(&bytes);
            self.terminal.screen = Some(session.snapshot());
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(crate) fn paste_into_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if let Some(session) = self.terminal.session.as_mut() {
            let bytes = session.paste_bytes(&text);
            session.write(&bytes);
            self.terminal.screen = Some(session.snapshot());
            cx.notify();
        }
    }

    /// Consumes the pixel bounds captured during the last prepaint and resizes the PTY when
    /// the grid gained or lost columns or rows.
    ///
    /// Runs inside `render`, so it never calls `cx.notify()`: the frame being built already
    /// carries the new size and the next PTY wake-up supplies fresh content.
    pub(crate) fn sync_terminal_size_from_bounds(&mut self) {
        if self.terminal.session.is_none() {
            return;
        }
        let measured = self.terminal.bounds_slot.lock().ok().and_then(|slot| *slot);
        let Some((width, height)) = measured else {
            return;
        };
        let next = TerminalSize::from_pixels(width, height, terminal_cell_width_px());
        if next == self.terminal.size {
            return;
        }
        self.terminal.size = next;
        if let Some(session) = self.terminal.session.as_mut() {
            session.resize(next);
            self.terminal.screen = Some(session.snapshot());
        }
    }

    /// Tails the PTY wake-up channel: refreshes the cached grid once per read batch and
    /// reports child exit. This task lives exactly as long as the pane is open, so a
    /// closed pane runs no task and no timer.
    pub(crate) fn start_terminal_wake_pump(&mut self, cx: &mut Context<Self>) {
        if self.terminal.wake_task.is_some() {
            return;
        }
        if self.terminal.wake_rx.is_none() {
            let (wake_tx, wake_rx) = tokio::sync::mpsc::unbounded_channel();
            self.terminal.wake_tx = Some(wake_tx);
            self.terminal.wake_rx = Some(wake_rx);
        }
        let Some(mut wake_rx) = self.terminal.wake_rx.take() else {
            return;
        };
        self.terminal.wake_task = Some(cx.spawn(async move |this, cx| {
            while wake_rx.recv().await.is_some() {
                // Coalesce a burst of read batches into one snapshot + one redraw, so a
                // chatty command cannot turn into per-batch grid copies.
                while wake_rx.try_recv().is_ok() {}
                let alive = this
                    .update(cx, |view, cx| {
                        view.refresh_terminal_screen();
                        if view
                            .terminal
                            .session
                            .as_mut()
                            .is_some_and(|session| session.poll_exited())
                        {
                            view.terminal.session = None;
                            view.terminal.error = Some(
                                "Terminal session ended. Press Reconnect to start a new one."
                                    .to_string(),
                            );
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    /// Drops the wake task and its channel pair. The next open creates a fresh pair, so a
    /// closed pane owns neither a task nor an open channel.
    fn reset_terminal_wake_pump(&mut self) {
        self.terminal.wake_task = None;
        self.terminal.wake_tx = None;
        self.terminal.wake_rx = None;
    }

    /// Renders the pane body (grid + header). Returns `None` when the pane is closed.
    pub(crate) fn render_terminal_pane(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        if !self.terminal.is_open() {
            return None;
        }
        // Re-fit the PTY to the pane that was measured last frame. No notify: this frame
        // already carries the new grid.
        self.sync_terminal_size_from_bounds();
        let host_label = match self.terminal.session.as_ref() {
            Some(session) if session.target.is_ssh() => {
                let host = match &session.target {
                    TerminalTarget::Ssh { host_label, .. } => host_label.as_str(),
                    TerminalTarget::Local { .. } => "ssh",
                };
                format!("{host} · {}", session.target.label())
            }
            Some(session) => format!("Local · {}", session.command.program),
            None => "Terminal".to_string(),
        };
        let mono = cx.theme().mono_font_family.clone();
        let header = h_flex()
            .id("terminal-header")
            .test_support()
            .w_full()
            .h(px(TERMINAL_HEADER_HEIGHT_PX))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px_3()
            .gap_2()
            .bg(crate::theme::bg_surface())
            .border_b_1()
            .border_color(crate::theme::border_subtle())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(crate::theme::text_secondary())
                    .child(host_label),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .flex_shrink_0()
                    .child(
                        Button::new("terminal-clear")
                            .xsmall()
                            .icon(lucide_icon(icons::TRASH_2, 16.0))
                            .label("Clear")
                            .accessibility_label("Clear terminal")
                            .tooltip("Clear terminal")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_terminal_pane(cx);
                            })),
                    )
                    .child(
                        Button::new("terminal-reconnect")
                            .xsmall()
                            .icon(lucide_icon(icons::REFRESH_CW, 16.0))
                            .label("Reconnect")
                            .accessibility_label("Reconnect terminal")
                            .tooltip("Restart terminal")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reconnect_terminal_pane(cx);
                            })),
                    )
                    .child(
                        Button::new("terminal-close")
                            .xsmall()
                            .icon(lucide_icon(icons::X, 12.0))
                            .label("Close")
                            .accessibility_label("Close terminal")
                            .tooltip(crate::icons::shortcut_tooltip(
                                "Close terminal",
                                "view.chat_terminal_toggle",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_terminal_pane(cx);
                            })),
                    ),
            );

        // A status line (spawn failure, ended session) rides above the grid so the last
        // screenful stays readable instead of being replaced by an error message.
        // Mounted only when needed: an empty line would push the last row out of the pane.
        let status_line = self.terminal.error.as_ref().map(|error| {
            div()
                .id("terminal-error")
                .test_support()
                .w_full()
                .px_3()
                .py_1()
                .text_size(px(11.5))
                .text_color(crate::theme::accent_amber())
                .child(error.clone())
        });
        let grid_body: gpui_kit::AnyElement = match &self.terminal.screen {
            Some(screen) => render_screen(screen, mono, cx.entity().downgrade()),
            None => div()
                .id("terminal-starting")
                .test_support()
                .flex_1()
                .p_3()
                .text_size(px(12.0))
                .text_color(crate::theme::text_muted())
                .child("Starting terminal...")
                .into_any_element(),
        };
        let body_inner = v_flex()
            .flex_1()
            .min_h_0()
            .children(status_line)
            .child(grid_body);

        // Focus lives on the body, not the grid: a left click anywhere under the header
        // focuses it, and it stays mounted while there is no grid to show.
        let mut body = v_flex().flex_1().min_h_0().overflow_hidden();
        if let Some(focus_handle) = self.terminal.focus_handle.as_ref() {
            body = body.track_focus(focus_handle);
        }
        let body = body
            .id("terminal-scroll")
            .on_scroll(cx.listener(|this, event: &gpui_kit::ScrollEvent, _, cx| {
                let delta = match event.delta {
                    gpui_kit::ScrollDelta::Lines(lines) => lines.y.round() as i32,
                    gpui_kit::ScrollDelta::Pixels(pixels) => {
                        (pixels.y.as_f32() / TERMINAL_FONT_SIZE_PX).round() as i32
                    }
                };
                if delta == 0 {
                    return;
                }
                if let Some(session) = this.terminal.session.as_mut() {
                    // Positive wheel delta scrolls back into history.
                    session.scroll(-delta);
                    this.terminal.screen = Some(session.snapshot());
                    cx.notify();
                }
            }))
            .child(body_inner);

        let bounds_slot = self.terminal.bounds_slot.clone();
        // The outer pane is only a container: it captures the measured body bounds for
        // column/row maths and mounts nothing else.
        Some(
            v_flex()
                .w_full()
                .h(px(TERMINAL_PANE_HEIGHT_PX))
                .flex_shrink_0()
                .bg(crate::theme::bg_sidebar())
                .border_t_1()
                .border_color(crate::theme::border_subtle())
                .child(header)
                .child(body)
                .on_children_prepainted(move |child_bounds, _window, _cx| {
                    if let Some(bounds) = child_bounds.last()
                        && let Ok(mut slot) = bounds_slot.lock()
                    {
                        *slot = Some((bounds.size.width, bounds.size.height));
                    }
                })
                .id("terminal-pane")
                .test_support()
                .into_any_element(),
        )
    }
}

pub(super) fn render_screen(
    screen: &TerminalScreen,
    mono: gpui_kit::SharedString,
    view: gpui_kit::WeakEntity<crate::app::MultibotView>,
) -> gpui_kit::AnyElement {
    let mut grid = v_flex()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .p_2()
        .bg(crate::theme::bg_sidebar())
        .font_family(mono)
        .text_size(px(TERMINAL_FONT_SIZE_PX))
        .text_color(crate::theme::text_primary())
        .id("terminal-grid")
        .aria_value(screen.to_text())
        .test_support();
    // While scrolled back, the live cursor is not part of what is on screen.
    let cursor = screen.cursor.filter(|_| screen.display_offset == 0);
    for row in 0..screen.rows {
        let cursor_col = cursor
            .filter(|(cursor_row, _)| *cursor_row == row)
            .map(|(_, col)| col);
        let mut line = String::with_capacity(screen.cols);
        for col in 0..screen.cols {
            line.push(screen.cell(row, col).map_or(' ', |cell| cell.c));
        }
        let mut chars: Vec<char> = line.trim_end_matches(' ').chars().collect();
        if let Some(col) = cursor_col {
            chars.resize(chars.len().max(col + 1), ' ');
        }
        if chars.is_empty() {
            // Still render an empty run so the row keeps its height.
            grid = grid.child(div().h(px(TERMINAL_FONT_SIZE_PX * 1.35)).child(" "));
            continue;
        }
        let mut runs = h_flex().h(px(TERMINAL_FONT_SIZE_PX * 1.35));
        let links = screen.row_links(row);
        let link_at = |col| {
            links
                .iter()
                .find(|(range, _)| range.contains(&col))
                .map(|(_, url)| url)
        };
        let mut start = 0usize;
        while start < chars.len() {
            let cell = screen.cell(row, start);
            let fg = cell.map_or(TERMINAL_FG, |cell| cell.fg);
            let bg = cell.map_or(TERMINAL_BG, |cell| cell.bg);
            let is_cursor = cursor_col == Some(start);
            let mut end = start + 1;
            while end < chars.len() && !is_cursor && cursor_col != Some(end) {
                let next = screen.cell(row, end);
                let next_fg = next.map_or(TERMINAL_FG, |cell| cell.fg);
                let next_bg = next.map_or(TERMINAL_BG, |cell| cell.bg);
                if next_fg != fg || next_bg != bg || link_at(end) != link_at(start) {
                    break;
                }
                end += 1;
            }
            let text: String = chars[start..end].iter().collect();
            let mut run = div()
                .text_color(if is_cursor {
                    crate::theme::bg_sidebar()
                } else {
                    terminal_text_color(fg)
                })
                .child(gpui_kit::SharedString::from(text));
            if is_cursor {
                run = run.bg(crate::theme::accent_blue());
            } else if bg != TERMINAL_BG {
                run = run.bg(rgb_to_hsla(bg));
            }
            if let Some(url) = link_at(start) {
                let url = url.clone();
                let view = view.clone();
                runs = runs.child(
                    run.id(gpui_kit::SharedString::from(format!(
                        "terminal-link-{row}-{start}"
                    )))
                    .role(gpui_kit::Role::Link)
                    .test_support()
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .on_click(move |event, _, cx| {
                        if event.modifiers().control
                            && !event.is_right_click()
                            && !event.is_middle_click()
                        {
                            cx.stop_propagation();
                            let _ = view.update(cx, |view, cx| {
                                view.open_web_url(&url, cx);
                            });
                        }
                    }),
                );
            } else if is_cursor {
                runs = runs.child(run.id("terminal-cursor").test_support());
            } else {
                runs = runs.child(run);
            }
            start = end;
        }
        grid = grid.child(runs);
    }
    grid.into_any_element()
}
