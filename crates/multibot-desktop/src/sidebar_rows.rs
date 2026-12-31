use super::*;
use gpui_kit::{AppContext, Pixels};

pub(super) fn jump_badge_text_color() -> Hsla {
    theme::text_primary()
}

pub(super) fn render_jump_badge(
    id: SharedString,
    digit: SharedString,
    bg: Hsla,
    min_size: Pixels,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .min_w(min_size)
        .h(min_size)
        .px_1()
        .rounded(RADIUS_CHIP)
        .bg(bg)
        .border_1()
        .border_color(theme::border_subtle())
        .text_xs()
        .line_height(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(jump_badge_text_color())
        .child(digit)
}

impl MultibotView {
    pub(super) fn render_dev_stats_indicator(
        &self,
        rail: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (gpu_label, gpu_safe) = self.active_gpu_summary();
        v_flex()
            .relative()
            .items_start()
            .when(self.sidebar_state.dev_stats_expanded, |el| {
                el.child(
                    gpui_kit::deferred(
                        v_flex()
                            .id("dev-stats-details")
                            .test_support()
                            .absolute()
                            .bottom(px(28.0))
                            .left_0()
                            .w(px(280.0))
                            .p_2()
                            .gap_1()
                            .rounded(RADIUS_ROW)
                            .border_1()
                            .border_color(theme::border_subtle())
                            .occlude()
                            .bg(theme::bg_surface())
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(
                                Label::new(format!("GPU: {gpu_label}"))
                                    .id("dev-stats-gpu")
                                    .text_color(theme::text_secondary()),
                            )
                            .child(
                                Label::new(self.footprint_label.clone())
                                    .id("dev-stats-footprint")
                                    .text_color(theme::text_secondary()),
                            )
                            .child(
                                Label::new(self.connection.connection_status.clone())
                                    .id("dev-stats-connection")
                                    .text_color(theme::text_secondary()),
                            )
                            .child(
                                Button::new("dev-stats-gpu-settings")
                                    .small()
                                    .label("GPU settings")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.sidebar_state.dev_stats_expanded = false;
                                        this.table_modal_state.close();
                                        this.settings_tab = crate::settings::SettingsTab::Gpu;
                                        this.set_main_surface(MainSurface::Settings);
                                        this.close_palette();
                                        this.focus_active_surface_default(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .with_priority(1),
                )
            })
            .child(
                h_flex()
                    .id("gpu-status-card")
                    .role(Role::Button)
                    .aria_label(if gpu_safe {
                        "Changelog"
                    } else {
                        "Developer stats"
                    })
                    .aria_expanded(self.sidebar_state.dev_stats_expanded)
                    .test_support()
                    .h(px(26.0))
                    .px_2p5()
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .gap_1()
                    .items_center()
                    .rounded(RADIUS_CHIP)
                    .text_xs()
                    .text_color(theme::text_muted())
                    .hover(|s| s.bg(theme::bg_hover()))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.shell_host.focus_parent();
                            this.focus.root_focus_handle.focus(window, cx);
                            if this.active_gpu_summary().1 {
                                this.close_palette();
                                this.active_modal = ActiveModal::Changelog;
                            } else {
                                this.sidebar_state.dev_stats_expanded =
                                    !this.sidebar_state.dev_stats_expanded;
                            }
                            cx.notify();
                        }),
                    )
                    .when(!gpu_safe, |el| {
                        el.child(
                            div()
                                .id("version-gpu-warning")
                                .test_support()
                                .w(px(4.0))
                                .h(px(4.0))
                                .rounded(RADIUS_CHIP)
                                .bg(theme::accent_amber()),
                        )
                    })
                    .when(rail && gpu_safe, |el| el.child(Label::new("v")))
                    .when(!rail, |el| {
                        el.child(
                            Label::new(format!("v{}", multibot_proto::build_version()))
                                .id("sidebar-version-text"),
                        )
                    }),
            )
    }

    pub(super) fn render_sidebar_session_row(
        &self,
        id: SharedString,
        row: &SidebarRow,
        is_selected: bool,
        jump_digit: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + Styled {
        let key_left = row.session_key.clone();
        let key_right = row.session_key.clone();
        let is_renaming = self
            .sidebar_state
            .rename
            .as_ref()
            .is_some_and(|r| r.session_key == row.session_key);
        let rename_draft = if is_renaming {
            self.sidebar_state
                .rename
                .as_ref()
                .map(InlineRenameState::render_text)
        } else {
            None
        };
        let session = self.find_session_by_key(&row.session_key);
        let recede = should_recede_sidebar_row(
            is_selected,
            row.unread,
            session.as_ref().is_some_and(|s| s.working),
            session
                .as_ref()
                .is_some_and(|s| s.waiting_for_permission || s.blocked_reason.is_some()),
        );
        let room_members = self
            .room_sidebar_item(&row.session_key)
            .map(|item| item.member_count);
        let subtitle = match room_members {
            Some(1) => "Room · 1 bot".to_string(),
            Some(count) => format!("Room · {count} bots"),
            None => session_subtitle(row.agent, row.cwd.as_deref(), None),
        };
        let key_hover = row.session_key.clone();
        let drop_group = if self.sidebar_state.active_workspace_view == WorkspaceView::Frequent {
            None
        } else {
            row.group_id.clone()
        };

        div()
            .id(id.clone())
            .role(Role::Button)
            .test_support()
            .px_3()
            .py_2()
            .h(px(36.0))
            .rounded(RADIUS_ROW)
            .bg(if is_selected {
                theme::bg_active_row()
            } else {
                theme::bg_sidebar()
            })
            .hover(|s| s.bg(theme::bg_hover()))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, hovered, _, cx| {
                let next = if *hovered {
                    Some(key_hover.clone())
                } else if this.sidebar_state.hovered_session_key.as_deref() == Some(&key_hover) {
                    None
                } else {
                    return;
                };
                if this.sidebar_state.hovered_session_key != next {
                    this.sidebar_state.hovered_session_key = next;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_session_key_with_tracking(&key_left, false, cx);
            }))
            .when(!is_renaming, |el| {
                // GPUI starts a drag only after moving more than 2px and suppresses the click.
                el.on_drag(
                    SidebarSessionDrag {
                        session_key: row.session_key.clone(),
                        title: row.title.clone(),
                    },
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
            })
            .drag_over::<SidebarSessionDrag>(|style, _, _, _| style.bg(theme::bg_hover()))
            .on_drop(cx.listener(move |this, drag: &SidebarSessionDrag, _, cx| {
                this.drop_sidebar_session(&drag.session_key, drop_group.as_deref(), cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.open_palette_tab_context(key_right.clone(), window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap_2p5()
                    .child(self.render_session_favicon(&row.session_key, row.agent, "sidebar"))
                    .child(v_flex().flex_1().min_w_0().child(
                        if let Some(draft_text) = rename_draft {
                            div()
                                .id("sidebar-rename-input")
                                .test_support()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(6.0))
                                .bg(theme::bg_surface())
                                .border_1()
                                .border_color(theme::accent_blue())
                                .text_sm()
                                .text_color(theme::text_primary())
                                .truncate()
                                .child(draft_text)
                                .into_any_element()
                        } else {
                            div()
                                .text_sm()
                                .font_weight(if row.unread {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if row.muted {
                                    theme::text_muted()
                                } else if recede {
                                    theme::text_secondary()
                                } else {
                                    theme::text_primary()
                                })
                                .truncate()
                                .child(row.title.clone())
                                .test_text(row.title.clone())
                                .into_any_element()
                        },
                    ))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .when(
                                self.sidebar_state.hovered_session_key.as_deref()
                                    == Some(row.session_key.as_str()),
                                |el| {
                                    el.child(
                                        div()
                                            .id(format!("sidebar-hover-meta-{}", row.session_key))
                                            .test_support()
                                            .flex_shrink_0()
                                            .max_w(px(120.0))
                                            .truncate()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(RADIUS_CHIP)
                                            .bg(theme::bg_surface())
                                            .border_1()
                                            .border_color(theme::border_subtle())
                                            .text_size(px(10.5))
                                            .line_height(px(14.0))
                                            .text_color(theme::text_muted())
                                            .child(Label::new(subtitle)),
                                    )
                                },
                            )
                            .when_some(
                                session.as_ref().filter(|s| !s.subworkers.is_empty()),
                                |el, session| {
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
                                            .id(format!("sidebar-subworkers-{}", row.session_key))
                                            .test_support()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_1()
                                            .tooltip(move |window, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    tooltip.clone(),
                                                )
                                                .build(window, cx)
                                            })
                                            .child(
                                                lucide_icon(icons::BOT, 13.0)
                                                    .text_color(theme::text_muted()),
                                            )
                                            .child(
                                                Label::new(count.to_string())
                                                    .text_xs()
                                                    .text_color(theme::text_secondary()),
                                            ),
                                    )
                                },
                            )
                            .when_some(
                                session.as_ref().and_then(SessionSummary::active_proactive),
                                |el, proactive| {
                                    let tooltip = crate::app::proactive_tooltip(proactive);
                                    el.child(
                                        div()
                                            .id(format!("sidebar-proactive-{}", row.session_key))
                                            .test_support()
                                            .flex_shrink_0()
                                            .tooltip(move |window, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone())
                                                    .build(window, cx)
                                            })
                                            .child(
                                                lucide_icon(icons::CLOCK, 13.0).text_color(theme::text_muted()),
                                            ),
                                    )
                                },
                            )
                            .when(
                                session.as_ref().is_some_and(|s| s.waiting_for_permission),
                                |el| {
                                    el.child(
                                        div()
                                            .id(format!("sidebar-approval-{}", row.session_key))
                                            .test_support()
                                            .px_2()
                                            .py_0p5()
                                            .rounded(RADIUS_CHIP)
                                            .bg(gpui_kit::rgba(0xFBBF2418))
                                            .text_xs()
                                            .text_color(theme::accent_amber())
                                            .child("Approval"),
                                    )
                                },
                            )
                            .when_some(room_members, |el, count| {
                                let count = count.to_string();
                                el.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "sidebar-room-count-{}",
                                            row.session_id
                                        )))
                                        .test_support()
                                        .flex_shrink_0()
                                        .px_1p5()
                                        .rounded(RADIUS_CHIP)
                                        .bg(theme::chip_bg())
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .child(count.clone())
                                        .test_text(count),
                                )
                            })
                            .when(row.favorite, |el| {
                                el.child(
                                    lucide_icon(icons::BOOKMARK_FILLED, 14.0)
                                        .text_color(theme::text_secondary()),
                                )
                            })
                            .when(row.unread, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("{id}-status-dot")))
                                        .test_support()
                                        .w(px(7.0))
                                        .h(px(7.0))
                                        .rounded(RADIUS_CHIP)
                                        .bg(theme::accent_blue()),
                                )
                            })
                            .when_some(jump_digit, |el, digit| {
                                el.child(render_jump_badge(
                                    SharedString::from(format!("{id}-jump-badge")),
                                    SharedString::from(digit.to_string()),
                                    theme::bg_surface(),
                                    px(18.0),
                                ))
                            }),
                    ),
            )
    }

    pub(super) fn render_collapsed_sidebar(
        &self,
        layout: multibot_core::workspaces::SidebarLayout,
        unread_count: usize,
        jump_badges: bool,
        now: i64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_key = self.active_sidebar_item_key();

        // Derive 1..9 jump badges from layout.ctrl_digit_order (matching Open sidebar & Ctrl+1..9)
        let ctrl_digit_order = layout.ctrl_digit_order;
        let jump_index_for = |session_key: &str| -> Option<usize> {
            ctrl_digit_order
                .iter()
                .position(|k| k == session_key)
                .filter(|&i| i < 9)
                .map(|i| i + 1)
        };

        // Match the open sidebar, including deliberate Ctrl+G group collapse.
        let mut rail_rows = layout.pinned_tiles;
        for gv in layout.groups {
            if !gv.group.collapsed {
                rail_rows.extend(gv.items);
            }
        }
        rail_rows.extend(layout.recents);

        let mut ws_rail = v_flex().gap_1().items_center();
        let in_starred = self.sidebar_state.active_workspace_id == STARRED_WORKSPACE_ID;
        ws_rail = ws_rail.child(
            div()
                .id("ws-pill-starred")
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("Open Starred workspace")
                        .build(window, cx)
                })
                .role(Role::Button)
                .test_support()
                .w(px(28.0))
                .h(px(24.0))
                .rounded(RADIUS_CHIP)
                .bg(if in_starred {
                    theme::bg_active_row()
                } else {
                    theme::bg_surface()
                })
                .border_1()
                .border_color(if in_starred {
                    theme::text_secondary()
                } else {
                    theme::border_subtle()
                })
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(if in_starred {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.switch_to_workspace_and_select(
                            STARRED_WORKSPACE_ID.to_string(),
                            WorkspaceView::All,
                            cx,
                        );
                    }),
                )
                .child(lucide_icon(icons::BOOKMARK_FILLED, 14.0)),
        );

        for (idx, ws) in self
            .sidebar_state
            .workspace_store
            .visible_workspaces(now)
            .into_iter()
            .take(5)
            .enumerate()
        {
            let active = self.sidebar_state.active_workspace_id == ws.id;
            let ws_id = ws.id.clone();
            let initial: String = ws
                .name
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_else(|| "W".into());
            let accent = ws
                .color
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or_else(theme::text_secondary);
            ws_rail = ws_rail.child(
                div()
                    .id(SharedString::from(format!("ws-pill-{idx}")))
                    .role(Role::Button)
                    .test_support()
                    .w(px(28.0))
                    .h(px(24.0))
                    .rounded(RADIUS_CHIP)
                    .bg(if active {
                        theme::bg_active_row()
                    } else {
                        theme::bg_surface()
                    })
                    .border_1()
                    .border_color(if active {
                        accent
                    } else {
                        theme::border_subtle()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(if active {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.switch_to_workspace_and_select(
                                ws_id.clone(),
                                WorkspaceView::All,
                                cx,
                            );
                        }),
                    )
                    .child(initial),
            );
        }

        let active_child_idx = rail_rows
            .iter()
            .position(|row| active_key.as_deref() == Some(row.session_key.as_str()));
        let view = cx.entity().downgrade();
        let focus_key = active_key.clone();
        let mut avatars = v_flex()
            .flex_1()
            .min_h_0()
            .gap_1p5()
            .items_center()
            .on_children_prepainted(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    if focus_key.is_none()
                        || (this.sidebar_state.last_scrolled_key == focus_key
                            && this.sidebar_state.last_scrolled_mode == this.sidebar_state.mode)
                    {
                        return;
                    }
                    let handle = &this.sidebar_state.rail_scroll_handle;
                    if let Some(item) = active_child_idx.and_then(|idx| handle.bounds_for_item(idx))
                    {
                        let viewport = handle.bounds();
                        let offset = handle.offset();
                        if let Some(target_y) = compute_sidebar_focus_scroll_y(
                            f32::from(item.top() + offset.y),
                            f32::from(item.bottom() + offset.y),
                            f32::from(viewport.top()),
                            f32::from(viewport.bottom()),
                            f32::from(-offset.y).max(0.0),
                            f32::from(handle.max_offset().y).max(0.0),
                        ) {
                            handle.set_offset(Point {
                                x: offset.x,
                                y: px(-target_y),
                            });
                            cx.notify();
                        }
                    }
                    this.sidebar_state.last_scrolled_key = focus_key.clone();
                    this.sidebar_state.last_scrolled_mode = this.sidebar_state.mode;
                });
            })
            .id("sessions-scroll")
            .test_support()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_state.rail_scroll_handle);
        if self.chat_state.draft_session.is_some() {
            avatars = avatars.child(
                div()
                    .id("sidebar-rail-draft")
                    .test_support()
                    .role(Role::Button)
                    .w(px(36.0))
                    .h(px(36.0))
                    .flex_shrink_0()
                    .rounded(px(10.0))
                    .bg(theme::bg_active_row())
                    .border_1()
                    .border_color(theme::text_secondary())
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("New chat").build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.inputs
                            .prompt_input
                            .update(cx, |input, cx| input.focus(window, cx));
                    }))
                    .child("NC")
                    .test_text("NC"),
            );
        }
        for (idx, row) in rail_rows.iter().enumerate() {
            let is_selected = active_key.as_deref() == Some(row.session_key.as_str());
            let key_left = row.session_key.clone();
            let key_right = row.session_key.clone();
            let badge = if jump_badges {
                jump_index_for(&row.session_key).map(|n| n.to_string())
            } else {
                None
            };
            let dot_color = if row.unread {
                Some(theme::accent_blue())
            } else if row.favorite {
                Some(theme::text_secondary())
            } else {
                None
            };

            avatars = avatars.child(
                div()
                    .id(SharedString::from(format!("rail-session-{idx}")))
                    .role(Role::Button)
                    .test_support()
                    .relative()
                    .w(px(36.0))
                    .h(px(36.0))
                    .flex_shrink_0()
                    .rounded(px(10.0))
                    .bg(if is_selected {
                        theme::bg_active_row()
                    } else {
                        theme::bg_surface()
                    })
                    .border_1()
                    .border_color(if is_selected {
                        theme::text_secondary()
                    } else {
                        theme::border_subtle()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if is_selected {
                        theme::text_primary()
                    } else {
                        theme::text_secondary()
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.open_session_key_with_tracking(&key_left, false, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, window, cx| {
                            this.open_palette_tab_context(key_right.clone(), window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .tooltip({
                        let label = format!(
                            "{}\n{}",
                            row.title,
                            session_subtitle(row.agent, row.cwd.as_deref(), None)
                        );
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                .build(window, cx)
                        }
                    })
                    .child(self.render_session_favicon(&row.session_key, row.agent, "rail"))
                    .when_some(badge, |el, digit| {
                        el.child(div().absolute().top_0().right_0().child(render_jump_badge(
                            SharedString::from(format!("rail-session-{idx}-jump-badge")),
                            SharedString::from(digit),
                            theme::bg_surface(),
                            px(22.0),
                        )))
                    })
                    .when_some(dot_color, |el, col| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("rail-session-{idx}-status")))
                                .test_support()
                                .absolute()
                                .right_0()
                                .bottom_0()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded(RADIUS_CHIP)
                                .bg(col)
                                .border_1()
                                .border_color(theme::bg_sidebar()),
                        )
                    }),
            );
        }

        v_flex()
            .id("sidebar-rail")
            .test_support()
            .w(px(56.0))
            .h_full()
            .bg(theme::bg_sidebar())
            .border_r_1()
            .border_color(theme::border_subtle())
            .py_2()
            .px_1p5()
            .gap_2()
            .items_center()
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                this.handle_modifiers_changed(ev, cx);
            }))
            .child(
                Button::new("open-palette-btn")
                    .xsmall()
                    .icon(lucide_icon(icons::COMMAND, 16.0))
                    .label("K")
                    .accessibility_label("Command palette")
                    .tooltip(crate::icons::shortcut_tooltip(
                        "Command Palette",
                        "palette.open",
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_palette(window, cx);
                    })),
            )
            .when(self.main_surface != MainSurface::Inbox, |el| {
                el.child(
                    div()
                        .id("sidebar-inbox-btn")
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                crate::icons::shortcut_tooltip("Inbox", "inbox.open"),
                            )
                            .build(window, cx)
                        })
                        .role(Role::Button)
                        .test_support()
                        .w(px(32.0))
                        .h(px(26.0))
                        .rounded(RADIUS_CHIP)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(if unread_count > 0 {
                            theme::accent_blue()
                        } else {
                            theme::border_subtle()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(if unread_count > 0 {
                            theme::accent_blue()
                        } else {
                            theme::text_muted()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_inbox_first_split(window, cx);
                            }),
                        )
                        .child(if unread_count > 0 {
                            unread_count.to_string()
                        } else {
                            "In".to_string()
                        }),
                )
            })
            .child(ws_rail)
            .child(avatars)
            // Update card intentionally omitted in Collapsed rail mode to prevent overflow.
            .child(self.render_dev_stats_indicator(true, cx))
    }
}
