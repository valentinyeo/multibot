use super::*;
use crate::icons::{self, lucide_icon};
use gpui_kit::component::label::Label;

impl MultibotView {
    pub(crate) fn embedded_shell_visible(&self) -> bool {
        should_show_embedded_shell(
            self.main_surface,
            self.active_modal,
            self.selection.selected_session.as_ref().map(|s| s.agent),
            self.chat_state.find_open,
            self.sidebar_state.rename.is_some() || self.sidebar_state.new_workspace_draft.is_some(),
        ) && !self.table_modal_state.is_open()
            && !self.slash_picker_state.is_open()
            && !(self.sidebar_rendered() && self.sidebar_state.dev_stats_expanded)
    }

    pub(crate) fn restore_embedded_shell_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        {
            if should_restore_shell_focus(
                window.is_window_active(),
                self.main_surface,
                self.active_modal,
                self.selection.selected_session.as_ref().map(|s| s.agent),
                self.chat_state.find_open,
                self.sidebar_state.rename.is_some()
                    || self.sidebar_state.new_workspace_draft.is_some(),
                false,
            ) && !self.table_modal_state.is_open()
                && !self.computer.is_open()
                && !self.slash_picker_state.is_open()
                && !(self.sidebar_rendered() && self.sidebar_state.dev_stats_expanded)
                && !(self.terminal.is_open()
                    && self
                        .terminal
                        .focus_handle
                        .as_ref()
                        .is_some_and(|h| h.is_focused(window)))
            {
                self.sync_embedded_shell(window, cx);
                if let Some(host) = &self.shell_host.native {
                    host.focus_visible();
                }
            }
        }
        #[cfg(not(windows))]
        let _ = (window, cx);
    }

    pub(crate) fn reconnect_embedded_shell(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.selection.selected_session {
            let key = ShellEntryKey::new(self.active_session_host(), &session.id);
            self.shell_host.entries.remove(&key);
        }
        cx.notify();
    }

    pub(super) fn active_shell_key(&self) -> Option<ShellEntryKey> {
        self.selection
            .selected_session
            .as_ref()
            .filter(|session| session.agent == AgentKind::Shell && !session.archived)
            .map(|session| ShellEntryKey::new(self.active_session_host(), &session.id))
    }

    /// How to start the console for the selected shell: PowerShell or CMD on `This PC`, else an
    /// SSH client attached to the server's tmux session.
    pub(super) fn shell_launch_spec(
        &self,
        key: &ShellEntryKey,
        client_id: &str,
        cx: &gpui_kit::App,
    ) -> Result<ShellLaunchSpec> {
        if key.is_local() {
            let session = self.selection.selected_session.as_ref();
            let shell = session
                .and_then(|session| LocalWindowsShell::from_source_path(&session.source_path))
                .unwrap_or_default();
            return ShellLaunchSpec::for_local_windows(
                shell.id(),
                session.and_then(|session| session.cwd.as_deref()),
            );
        }
        let host = self
            .settings
            .ssh_hosts
            .iter()
            .find(|h| h.name == key.host)
            .or_else(|| {
                cx.global::<crate::state::SharedAppStore>()
                    .host_connections
                    .get(&key.host)
                    .and_then(|c| {
                        if let multibot_core::DaemonTarget::RemoteSsh { host, .. } = &c.target {
                            Some(host)
                        } else {
                            None
                        }
                    })
            })
            .ok_or_else(|| anyhow::anyhow!("No SSH host configured for this shell"))?;
        ShellLaunchSpec::from_host_and_session(host, client_id, &key.session_id)
    }

    pub(crate) fn sync_embedded_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut live: Vec<_> = if self.connection.host_sessions.is_empty() {
            self.connection
                .sessions
                .iter()
                .filter(|s| s.agent == AgentKind::Shell && !s.archived)
                .map(|s| (self.active_session_host().to_string(), s.id.clone()))
                .collect()
        } else {
            self.connection
                .host_sessions
                .iter()
                .filter(|(_, s)| s.agent == AgentKind::Shell && !s.archived)
                .map(|(h, s)| (h.clone(), s.id.clone()))
                .collect()
        };
        // A restarting local daemon lists no sessions for a moment, but the consoles on this PC
        // still run. Only a session listed as archived has really ended.
        live.extend(
            self.shell_host
                .entries
                .keys()
                .filter(|key| {
                    key.is_local()
                        && !self
                            .connection
                            .host_sessions
                            .iter()
                            .any(|(host, s)| *host == key.host && s.id == key.session_id)
                })
                .map(|key| (key.host.clone(), key.session_id.clone())),
        );
        self.shell_host.retain_live(&live);
        #[cfg(windows)]
        if let Some(host) = &self.shell_host.native {
            let text_input_focused = window.focused(cx).is_some_and(|focus| {
                focus != self.focus.root_focus_handle
                    && self.chat_state.focus_handle.as_ref() != Some(&focus)
            });
            host.set_text_input_focus(text_input_focused);
            host.set_kill_confirmation(
                self.sidebar_state
                    .pending_shell_dissolve
                    .as_ref()
                    .is_some_and(|(key, _)| {
                        self.selection
                            .selected_session
                            .as_ref()
                            .is_some_and(|session| self.session_key_for(session) == *key)
                    }),
            );
        }
        let active = self
            .embedded_shell_visible()
            .then(|| self.active_shell_key())
            .flatten();
        self.shell_host
            .reconcile(active.as_ref(), None, !self.computer.is_open());
        let Some(key) = active else { return };
        if !live.contains(&(key.host.clone(), key.session_id.clone())) {
            return;
        }
        self.shell_host.touch(&key);
        if self.shell_host.entries.contains_key(&key) {
            return;
        }
        let state = ShellState::new(ShellConnection::Disconnected(String::new()));
        let spec = self.shell_launch_spec(&key, &state.client_id, cx);
        self.shell_host.insert(key.clone(), state);
        let spec = match spec {
            Ok(spec) => spec,
            Err(err) => {
                self.shell_host.entries.get_mut(&key).unwrap().connection =
                    ShellConnection::Disconnected(err.to_string());
                return;
            }
        };
        #[cfg(not(windows))]
        {
            let _ = (spec, window, cx);
            self.shell_host.entries.get_mut(&key).unwrap().connection =
                ShellConnection::Disconnected("Native embedded shells require Windows".into());
        }
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let parent = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as usize,
                _ => {
                    self.shell_host.entries.get_mut(&key).unwrap().connection =
                        ShellConnection::Disconnected("No Windows window handle".into());
                    return;
                }
            };
            if self.shell_host.native.is_none() {
                let (shortcuts, mut shortcut_rx) = tokio::sync::mpsc::unbounded_channel();
                let (links, mut link_rx) = tokio::sync::mpsc::unbounded_channel();
                match native::NativeHost::new(parent, shortcuts, links) {
                    Ok(host) => self.shell_host.native = Some(host),
                    Err(err) => {
                        self.shell_host.entries.get_mut(&key).unwrap().connection =
                            ShellConnection::Disconnected(err.to_string());
                        return;
                    }
                }
                cx.spawn(async move |this, cx| {
                    while let Some(url) = link_rx.recv().await {
                        if this
                            .update(cx, |view, cx| {
                                view.open_web_url(&url, cx);
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
                let weak = cx.entity().downgrade();
                window
                    .spawn(cx, async move |cx| {
                        while let Some(key) = shortcut_rx.recv().await {
                            if cx
                                .update(|window, cx| {
                                    if let Some(view) = weak.upgrade() {
                                        if let Some(host) = &view.read(cx).shell_host.native {
                                            host.focus_parent();
                                        }
                                        view.read(cx)
                                            .focus
                                            .root_focus_handle
                                            .clone()
                                            .focus(window, cx);
                                        window.dispatch_keystroke(key, cx);
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
            }
            self.shell_host.generation += 1;
            let generation = self.shell_host.generation;
            self.shell_host.entries.get_mut(&key).unwrap().connection =
                ShellConnection::Connecting(generation);
            let job = self.shell_host.native.as_ref().unwrap().job.clone();
            let control = self.shell_host.entries[&key].spawn_control.0.clone();
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let (exit_tx, exit_rx) = tokio::sync::oneshot::channel();
            // The look lives on the UI thread; the console colors are set on the worker.
            let day = crate::theme::is_day();
            let spawn = std::thread::Builder::new()
                .name("native-shell".into())
                .spawn(move || {
                    let result = native::spawn(spec, job, parent, control, day);
                    let process = result.as_ref().ok().map(|h| h.process.clone());
                    if ready_tx.send(result).is_err() {
                        return;
                    }
                    if let Some(process) = process {
                        process.wait();
                    }
                    let _ = exit_tx.send(());
                });
            if let Err(error) = spawn {
                self.shell_host.entries.get_mut(&key).unwrap().connection =
                    ShellConnection::Disconnected(error.to_string());
                return;
            }
            cx.spawn(async move |this, cx| {
                let Ok(result) = ready_rx.await else { return };
                let _ = this.update(cx, |view, cx| {
                    if let Some(state) = view.shell_host.entries.get_mut(&key)
                        && matches!(state.connection, ShellConnection::Connecting(g) if g == generation)
                    {
                        state.connection = match result {
                            Ok(mut handle) => {
                                handle.generation = generation;
                                ShellConnection::Connected { handle }
                            }
                            Err(error) => ShellConnection::Disconnected(error.to_string()),
                        };
                        cx.notify();
                    }
                });
                if exit_rx.await.is_ok() {
                    let _ = this.update(cx, |view, cx| {
                        if let Some(state) = view.shell_host.entries.get_mut(&key)
                            && matches!(&state.connection, ShellConnection::Connected { handle } if handle.generation == generation)
                        {
                            state.connection = ShellConnection::Disconnected(key.exited_status().into());
                            cx.notify();
                        }
                    });
                }
            }).detach();
        }
    }

    pub(crate) fn render_shell_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.selection.selected_session.as_ref().unwrap();
        let key = self.session_key_for(session);
        let confirming_kill = self
            .sidebar_state
            .pending_shell_dissolve
            .as_ref()
            .is_some_and(|(pending, _)| pending == &key);
        let title = self
            .sidebar_state
            .workspace_store
            .effective_title(&key, &session.title)
            .to_string();
        let host = self
            .selection
            .selected_session_host
            .as_deref()
            .or(self.connection.connected_host.as_deref())
            .unwrap_or("server");
        let workspace = self
            .sidebar_state
            .workspace_store
            .session_meta
            .get(&key)
            .and_then(|m| m.workspace_id.as_ref())
            .and_then(|id| {
                self.sidebar_state
                    .workspace_store
                    .workspaces
                    .iter()
                    .find(|w| &w.id == id)
            })
            .map(|w| w.name.clone())
            .unwrap_or_default();
        let header_rename = self
            .sidebar_state
            .rename
            .as_ref()
            .filter(|r| {
                r.session_key == key && self.sidebar_state.mode != multibot_core::SidebarMode::Open
            })
            .map(|r| r.draft.clone());
        let body_index = 1 + usize::from(self.chat_state.find_open);
        let active_key = ShellEntryKey::new(self.active_session_host(), &session.id);
        let weak = cx.entity().downgrade();
        let column = v_flex()
            .flex_1()
            .when(!self.settings.shell_fullscreen, |el| el.max_w(px(760.0)))
            .mx_auto()
            .min_w_0()
            .h_full()
            .bg(theme::bg_canvas())
            .child(
                h_flex()
                    .h(px(SHELL_HEADER_HEIGHT))
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.shell_host.focus_parent();
                            this.focus.root_focus_handle.focus(window, cx);
                        }),
                    )
                    .child(if let Some(draft) = header_rename {
                        h_flex()
                            .id("header-rename-input")
                            .test_support()
                            .h(px(28.0))
                            .px_3()
                            .items_center()
                            .justify_center()
                            .rounded(theme::RADIUS_CHIP)
                            .bg(theme::bg_surface())
                            .max_w(px(if confirming_kill { 140.0 } else { 250.0 }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .line_height(px(18.0))
                                    .text_center()
                                    .text_color(theme::text_primary())
                                    .child(format!("{draft}|")),
                            )
                    } else {
                        h_flex()
                            .id("shell-title")
                            .test_support()
                            .h(px(28.0))
                            .px_3()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .rounded(theme::RADIUS_CHIP)
                            .bg(theme::bg_surface())
                            .hover(|s| s.bg(theme::bg_hover()))
                            .tooltip(|window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Show chat info")
                                    .build(window, cx)
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_chat_info(window, cx)
                                }),
                            )
                            .max_w(px(if confirming_kill { 140.0 } else { 250.0 }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .line_height(px(18.0))
                                    .text_center()
                                    .text_color(theme::text_primary())
                                    .child(title),
                            )
                    })
                    .when(!session.subworkers.is_empty(), |el| {
                        let count = session.subworkers.len();
                        let tooltip = format!(
                            "{count} active {}\n{}",
                            if count == 1 {
                                "subworker"
                            } else {
                                "subworkers"
                            },
                            session
                                .subworkers
                                .iter()
                                .map(|worker| worker.label.as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        );
                        el.child(
                            h_flex()
                                .id("shell-subworkers")
                                .test_support()
                                .flex_shrink_0()
                                .items_center()
                                .gap_1()
                                .tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone())
                                        .build(window, cx)
                                })
                                .child(
                                    lucide_icon(icons::BOT, 13.0).text_color(theme::text_muted()),
                                )
                                .child(
                                    Label::new(count.to_string())
                                        .text_xs()
                                        .text_color(theme::text_secondary()),
                                ),
                        )
                    })
                    .when(!confirming_kill, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .max_w(px(320.0))
                                .truncate()
                                .text_color(theme::text_muted())
                                .child(format!("{host} · {}", session.id)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .rounded(theme::RADIUS_CHIP)
                                .bg(theme::bg_surface())
                                .px_2()
                                .py_1()
                                .text_color(theme::text_secondary())
                                .child(workspace),
                        )
                    })
                    .child(div().flex_1())
                    .when(confirming_kill, |el| {
                        let kill_key = key.clone();
                        el.child(
                            h_flex()
                                .id("shell-kill-confirmation")
                                .flex_shrink_0()
                                .test_support()
                                .gap_2()
                                .px_3()
                                .py_1()
                                .rounded(theme::RADIUS_CHIP)
                                .bg(theme::bg_surface())
                                .text_xs()
                                .text_color(theme::accent_amber())
                                .child("Press Ctrl+Shift+W again to kill shell")
                                .child(Button::new("shell-kill").small().label("Kill").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.dissolve_session_key_confirmed(&kill_key, cx);
                                    }),
                                ))
                                .child(
                                    Button::new("shell-kill-cancel")
                                        .small()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar_state.pending_shell_dissolve = None;
                                            this.notice = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when(!confirming_kill, |el| {
                        el.child(
                            Button::new("shell-reconnect")
                                .small()
                                .label("Reconnect")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.reconnect_embedded_shell(cx)),
                                ),
                        )
                    }),
            )
            .when_some(self.render_find_bar(760.0, cx), |el, bar| el.child(bar))
            .child(
                div()
                    .id("shell-viewport")
                    .test_support()
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.focus.root_focus_handle.focus(window, cx);
                            this.restore_embedded_shell_focus(window, cx);
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .p_3()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(self.shell_host.status(&active_key)),
            )
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(bounds) = bounds.get(body_index) else {
                    return;
                };
                let rect = ShellViewportRect::from_bounds(
                    bounds.origin.x.as_f32(),
                    bounds.origin.y.as_f32(),
                    bounds.size.width.as_f32(),
                    bounds.size.height.as_f32(),
                    window.scale_factor(),
                );
                let _ = weak.update(cx, |view, _| {
                    if view.embedded_shell_visible()
                        && view.active_shell_key().as_ref() == Some(&active_key)
                    {
                        view.shell_host.reconcile(
                            Some(&active_key),
                            Some(rect),
                            !view.computer.is_open(),
                        );
                    }
                });
            })
            .id("server-shell-panel")
            .test_support();
        // Focus and keys belong to the row, so they reach both the shell column and the
        // terminal pane docked beside it.
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .when_some(self.chat_state.focus_handle.as_ref(), |el, handle| {
                el.track_focus(handle)
            })
            .capture_key_down(cx.listener(|this, event, window, cx| {
                this.handle_terminal_key_down(event, window, cx);
            }))
            .on_key_down(
                cx.listener(|this, event, window, cx| this.handle_chat_key_down(event, window, cx)),
            )
            .child(column)
            .when_some(self.render_terminal_pane(cx), |el, pane| el.child(pane))
    }
}
