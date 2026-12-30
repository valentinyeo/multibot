use super::*;
use multibot_core::outbox::ChatOutbox;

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

/// Shown when a chat cannot move to its CLI yet, because a turn is still running.
const CLI_BUSY_NOTICE: &str =
    "Wait for the active turn to finish before opening this session in the CLI.";

/// Shown when `Alt+C` falls back to a plain shell, because a turn is still running.
const CLI_BUSY_FALLBACK_NOTICE: &str =
    "Turn is still running; opened a plain shell. Click Open in CLI once it finishes.";

/// Shown when `Alt+C` is pressed in a room, which has no terminal of its own.
const ROOM_NOTICE: &str = "Open a chat to use its terminal.";

impl crate::app::MultibotView {
    /// Which chat's terminal belongs on screen right now.
    pub(crate) fn active_terminal_scope_key(&self) -> String {
        self.active_sidebar_item_key()
            .unwrap_or_else(|| DRAFT_TERMINAL_SCOPE.to_string())
    }

    /// Shows the terminal of the chat now on screen, or none. Call it after every change of
    /// the open chat or room. The pane may have been resized while this terminal was hidden.
    pub(crate) fn sync_terminal_active_scope(&mut self) {
        let scope = self.active_terminal_scope_key();
        self.terminal.set_active_scope(scope);
        let size = self.terminal.size;
        self.terminal
            .update_active_session(|session| session.resize(size));
    }

    /// `Alt+C` / `Ctrl+K → Toggle Terminal`: opens the pane (spawning the PTY) or closes it
    /// (dropping the PTY, its child and its reader thread).
    ///
    /// An idle chat with a resumable CLI opens straight in that CLI. A busy one gets a plain
    /// shell and a notice, because Multibot and the CLI would both write to the same session.
    pub(crate) fn toggle_terminal_pane(&mut self, cx: &mut Context<Self>) {
        self.sync_terminal_active_scope();
        if self.terminal.is_open() {
            self.close_terminal_pane(cx);
        } else if self.rooms.open.is_some() {
            // The room panel mounts no terminal, so a shell started here would stay invisible.
            self.notice = Some(ROOM_NOTICE.into());
        } else {
            let resume = self.active_cli_resume();
            let busy = resume.is_some() && self.is_active_session_dispatching_or_busy();
            let mode = match resume {
                Some(resume) if !busy => TerminalMode::Cli(resume),
                _ => TerminalMode::Shell,
            };
            self.open_terminal_pane(mode, cx);
            if busy {
                self.notice = Some(CLI_BUSY_FALLBACK_NOTICE.into());
            }
        }
        cx.notify();
    }

    /// Opens the active chat's terminal in `mode`. An open one keeps what it runs.
    fn open_terminal_pane(&mut self, mode: TerminalMode, cx: &mut Context<Self>) {
        if self.terminal.is_open() {
            self.terminal.ensure_focus_handle(cx);
            return;
        }
        // The pane docks beside the chat column, so opening it from the Inbox brings the
        // chat surface back rather than spawning an invisible shell.
        if self.main_surface == crate::state::MainSurface::Inbox {
            self.set_main_surface(crate::state::MainSurface::Chat);
        }
        self.terminal.active_or_insert().mode = mode;
        self.terminal.ensure_focus_handle(cx);
        self.spawn_terminal_for_active_session(cx);
    }

    pub(crate) fn close_terminal_pane(&mut self, cx: &mut Context<Self>) {
        self.terminal.close_active();
        cx.notify();
    }

    /// Puts the keyboard in the grid. Does nothing while the pane is closed.
    pub(crate) fn focus_terminal_pane(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal.is_open()
            && let Some(focus_handle) = &self.terminal.focus_handle
        {
            window.focus(focus_handle, cx);
        }
    }

    /// The CLI resume for the chat on screen, or `None` when that chat has none: a shell, an
    /// agent without a resume, a chat whose native id is not known yet, or a room.
    pub(crate) fn active_cli_resume(&self) -> Option<SessionCliResume> {
        if self.rooms.open.is_some() {
            return None;
        }
        SessionCliResume::for_session(self.selection.selected_session.as_ref()?)
    }

    /// `Open in CLI`: runs the active chat's own CLI in the pane, opening the pane if needed.
    ///
    /// Refuses while a turn runs, because Multibot and the CLI would both write to the same
    /// session. A refusal leaves the pane as it was. Returns `true` once the CLI was started.
    pub(crate) fn open_active_session_in_cli(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(resume) = self.active_cli_resume() else {
            return false;
        };
        if self.is_active_session_dispatching_or_busy() {
            self.notice = Some(CLI_BUSY_NOTICE.into());
            cx.notify();
            return false;
        }
        self.sync_terminal_active_scope();
        let mode = TerminalMode::Cli(resume);
        if self.terminal.is_open() {
            self.respawn_terminal(mode, cx);
        } else {
            self.open_terminal_pane(mode, cx);
        }
        true
    }

    /// `Plain shell`: swaps the CLI for a login shell in the same pane.
    pub(crate) fn return_terminal_to_shell(&mut self, cx: &mut Context<Self>) {
        self.respawn_terminal(TerminalMode::Shell, cx);
    }

    fn is_active_session_dispatching_or_busy(&self) -> bool {
        let Some(session) = self.selection.selected_session.as_ref() else {
            return false;
        };
        let host = self.active_session_host();
        let outbox_key = ChatOutbox::session_key(host, session.agent, &session.id);
        self.is_session_turn_busy(&self.session_key_for(session), session, host)
            || self
                .outbox
                .shared_chat_outbox
                .lock()
                .map(|shared| shared.outbox.dispatching.contains_key(&outbox_key))
                .unwrap_or(true)
    }

    /// Builds and spawns the transport for whatever the active session points at.
    pub(crate) fn spawn_terminal_for_active_session(&mut self, cx: &mut Context<Self>) {
        self.start_terminal_wake_pump(cx);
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

        let command = match stubbed.map(Ok).unwrap_or_else(|| {
            TerminalCommand::for_target(
                host_config.as_ref(),
                cwd.as_deref(),
                self.terminal.active_mode(),
            )
        }) {
            Ok(command) => command,
            Err(error) => {
                self.terminal.active_or_insert().error =
                    Some(format!("Could not start terminal: {error}"));
                cx.notify();
                return;
            }
        };
        let result =
            TerminalSession::spawn_command(target, command, size, self.terminal.wake_tx.clone());
        self.finish_terminal_spawn(result, cx);
    }

    fn finish_terminal_spawn(&mut self, result: Result<TerminalSession>, cx: &mut Context<Self>) {
        let pane = self.terminal.active_or_insert();
        match result {
            Ok(session) => {
                pane.screen = Some(session.snapshot());
                pane.session = Some(session);
                pane.error = None;
            }
            Err(error) => {
                pane.session = None;
                pane.screen = None;
                pane.error = Some(format!(
                    "Could not start terminal: {error}. Press Reconnect to try again."
                ));
            }
        }
        cx.notify();
    }

    /// Restarts what the pane was running. The chat can have moved to another CLI or id since
    /// then, so its resume is looked up again, never reused.
    pub(crate) fn reconnect_terminal_pane(&mut self, cx: &mut Context<Self>) {
        if matches!(self.terminal.active_mode(), TerminalMode::Cli(_))
            && self.active_cli_resume().is_some()
        {
            self.open_active_session_in_cli(cx);
        } else {
            self.return_terminal_to_shell(cx);
        }
    }

    /// Spawns again with a clean grid, keeping the pane open.
    fn respawn_terminal(&mut self, mode: TerminalMode, cx: &mut Context<Self>) {
        let pane = self.terminal.active_or_insert();
        pane.stop_session();
        pane.mode = mode;
        self.spawn_terminal_for_active_session(cx);
    }

    pub(crate) fn clear_terminal_pane(&mut self, cx: &mut Context<Self>) {
        if self.terminal.update_active_session(TerminalSession::clear) {
            cx.notify();
        }
    }

    /// Refreshes the cached grids from the emulators. Returns `true` when the terminal on
    /// screen changed and needs a redraw.
    pub(crate) fn refresh_terminal_screen(&mut self) -> bool {
        self.terminal.refresh_all()
    }

    /// Handles a keystroke while the grid has focus. Returns `true` when consumed.
    pub(crate) fn handle_terminal_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Modals own the keyboard; the grid only takes keys on the bare chat surface.
        if self.terminal.active_session().is_none()
            || self.active_modal != crate::state::ActiveModal::None
        {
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
        self.terminal
            .update_active_session(|session| session.write(&bytes));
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
        let pasted = self.terminal.update_active_session(|session| {
            let bytes = session.paste_bytes(&text);
            session.write(&bytes);
        });
        if pasted {
            cx.notify();
        }
    }

    /// Consumes the pixel bounds captured during the last prepaint and resizes the PTY when
    /// the grid gained or lost columns or rows.
    ///
    /// Runs inside `render`, so it never calls `cx.notify()`: the frame being built already
    /// carries the new size and the next PTY wake-up supplies fresh content.
    pub(crate) fn sync_terminal_size_from_bounds(&mut self) {
        if self.terminal.active_session().is_none() {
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
        self.terminal
            .update_active_session(|session| session.resize(next));
    }

    /// Tails the PTY wake-up channel shared by every chat's terminal: refreshes the cached
    /// grids once per read batch and reports child exits. It redraws only when the terminal on
    /// screen changed. The task ends with the last open terminal, so closed panes run no task
    /// and no timer.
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
                        if view.refresh_terminal_screen() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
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
        let host_label = match self.terminal.active_session() {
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
        // `Plain shell` only while the pane runs this chat's current CLI session.
        let cli_button = self.active_cli_resume().map(|resume| {
            if *self.terminal.active_mode() == TerminalMode::Cli(resume) {
                Button::new("terminal-plain-shell")
                    .xsmall()
                    .label("Plain shell")
                    .accessibility_label("Switch terminal to a plain shell")
                    .tooltip("Leave the CLI and open a plain shell")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.return_terminal_to_shell(cx);
                        this.focus_terminal_pane(window, cx);
                    }))
            } else {
                Button::new("terminal-open-in-cli")
                    .xsmall()
                    .label("Open in CLI")
                    .accessibility_label("Open this chat in its CLI")
                    .tooltip("Continue this chat in its own CLI")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.open_active_session_in_cli(cx) {
                            this.focus_terminal_pane(window, cx);
                        }
                    }))
            }
        });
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
                    .children(cli_button)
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
        let status_line = self.terminal.active_error().map(|error| {
            div()
                .id("terminal-error")
                .test_support()
                .w_full()
                .px_3()
                .py_1()
                .text_size(px(11.5))
                .text_color(crate::theme::accent_amber())
                .child(error.to_string())
        });
        let grid_body: gpui_kit::AnyElement = match self.terminal.active_screen() {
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
                // Positive wheel delta scrolls back into history.
                if this
                    .terminal
                    .update_active_session(|session| session.scroll(-delta))
                {
                    cx.notify();
                }
            }))
            .child(body_inner);

        let bounds_slot = self.terminal.bounds_slot.clone();
        let view = cx.entity().downgrade();
        // The outer pane is only a container: it captures the measured body bounds for
        // column/row maths and mounts nothing else.
        Some(
            v_flex()
                .w(relative(TERMINAL_PANE_WIDTH_RATIO))
                .min_w(px(TERMINAL_PANE_MIN_WIDTH_PX))
                .h_full()
                .min_h_0()
                .flex_shrink_0()
                .bg(crate::theme::bg_sidebar())
                .border_l_1()
                .border_color(crate::theme::border_subtle())
                .child(header)
                .child(body)
                .on_children_prepainted(move |child_bounds, _window, cx| {
                    let Some(bounds) = child_bounds.last() else {
                        return;
                    };
                    let (width, height) = (bounds.size.width, bounds.size.height);
                    if let Ok(mut slot) = bounds_slot.lock() {
                        *slot = Some((width, height));
                    }
                    // The next render applies the new size. Ask for one, or a program that
                    // prints nothing keeps its old grid after the window is resized.
                    let _ = view.update(cx, |view, cx| {
                        let size =
                            TerminalSize::from_pixels(width, height, terminal_cell_width_px());
                        if view.terminal.active_session().is_some() && view.terminal.size != size {
                            cx.notify();
                        }
                    });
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
            let underline = cell.is_some_and(|cell| cell.underline);
            let is_cursor = cursor_col == Some(start);
            let mut end = start + 1;
            while end < chars.len() && !is_cursor && cursor_col != Some(end) {
                let next = screen.cell(row, end);
                let next_fg = next.map_or(TERMINAL_FG, |cell| cell.fg);
                let next_bg = next.map_or(TERMINAL_BG, |cell| cell.bg);
                let next_underline = next.is_some_and(|cell| cell.underline);
                if next_fg != fg
                    || next_bg != bg
                    || next_underline != underline
                    || link_at(end) != link_at(start)
                {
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
            if underline {
                run = run.underline();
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
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Ctrl+Click to open")
                            .build(window, cx)
                    })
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
