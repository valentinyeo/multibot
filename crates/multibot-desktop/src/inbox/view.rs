use super::*;

impl MultibotView {
    pub(crate) fn render_inbox_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_unix_ms();
        let splits = self.inbox_visible_splits(now);
        // `inbox_state` may still point at a split that just dropped to `0` sessions (render is
        // `&self`, so it cannot normalize state). Show `All` instead of rows from a tab that is
        // no longer in the bar; the next key press normalizes the state for good.
        let active_split = if splits.contains(&self.inbox_state.active_split) {
            self.inbox_state.active_split.clone()
        } else if splits.contains(&InboxSplit::All) {
            InboxSplit::All
        } else {
            splits.first().cloned().unwrap_or(InboxSplit::All)
        };
        let filtered_rows = self.compute_inbox_rows_for(&active_split, now);
        let selected_idx = self
            .inbox_state
            .selected_row
            .min(filtered_rows.len().saturating_sub(1));

        let inputs = self.session_inputs();
        let lifecycle_count = |lifecycle| {
            inputs
                .iter()
                .filter(|input| {
                    self.sidebar_state.workspace_store.session_lifecycle(
                        &input.key,
                        input.summary,
                        now,
                    ) == lifecycle
                })
                .count()
        };
        let mut lifecycle_menu = v_flex()
            .id("inbox-lifecycle-menu")
            .test_support()
            .w(px(180.0))
            .p_1()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .shadow_lg()
            .occlude();
        for lifecycle in SessionLifecycle::ALL {
            let active = self.inbox_state.lifecycle == lifecycle;
            let label = format!("{}  {}", lifecycle.label(), lifecycle_count(lifecycle));
            lifecycle_menu = lifecycle_menu.child(
                div()
                    .id(SharedString::from(format!(
                        "inbox-view-{}",
                        lifecycle.label().to_lowercase()
                    )))
                    .role(Role::Button)
                    .test_support()
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_ROW)
                    .bg(if active {
                        theme::bg_active_row()
                    } else {
                        theme::bg_surface()
                    })
                    .text_xs()
                    .text_color(theme::text_primary())
                    .hover(|s| s.bg(theme::bg_hover()))
                    .cursor_pointer()
                    .child(label.clone().test_text(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.open_lifecycle_view(lifecycle, window, cx);
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        let label = format!(
            "{}  {}",
            self.inbox_state.lifecycle.label(),
            lifecycle_count(self.inbox_state.lifecycle)
        );
        let lifecycle_pill = div()
            .relative()
            .flex_shrink_0()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.inbox_state.lifecycle_menu_open {
                    this.inbox_state.lifecycle_menu_open = false;
                    cx.notify();
                }
            }))
            .child(
                h_flex()
                    .id("inbox-lifecycle-pill")
                    .role(Role::Button)
                    .test_support()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .rounded(RADIUS_CHIP)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .hover(|s| s.bg(theme::bg_hover()))
                    .text_xs()
                    .text_color(theme::text_primary())
                    .cursor_pointer()
                    .child(label.clone().test_text(label))
                    .child(lucide_icon(icons::CHEVRON_DOWN, 12.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.inbox_state.lifecycle_menu_open =
                                !this.inbox_state.lifecycle_menu_open;
                            this.focus_inbox(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .when(self.inbox_state.lifecycle_menu_open, |el| {
                el.child(gpui_kit::deferred(
                    div()
                        .absolute()
                        .top_full()
                        .right_0()
                        .pt_2()
                        .child(lifecycle_menu),
                ))
            });

        // 1. Canonical Workspace Splits Row (Frequent, All, Favorites, per-workspace)
        let mut split_row = h_flex()
            .flex_1()
            .min_w_0()
            .flex_wrap()
            .gap_1p5()
            .items_center();
        let mut ws_split_counter = 0usize;
        for split in splits {
            let active = active_split == split;
            let split_rows = self.compute_inbox_rows_for(&split, now);
            let count = split_rows.len();

            let (el_id, label): (SharedString, String) = match &split {
                InboxSplit::Frequent => (
                    SharedString::from("inbox-split-frequent"),
                    format!("Frequent  {count}"),
                ),
                InboxSplit::All => (SharedString::from("inbox-tab-all"), format!("All  {count}")),
                InboxSplit::Favorites => (
                    SharedString::from("inbox-split-favorites"),
                    format!("Favorites  {count}"),
                ),
                InboxSplit::Workspace(wid) => {
                    let idx = ws_split_counter;
                    ws_split_counter += 1;
                    let name = self
                        .sidebar_state
                        .workspace_store
                        .workspace_by_id(wid)
                        .map(|w| w.name.as_str())
                        .unwrap_or(wid.as_str());
                    (
                        SharedString::from(format!("inbox-split-ws-{idx}")),
                        format!("{name}  {count}"),
                    )
                }
            };

            let favorite = split == InboxSplit::Favorites;
            let split_clone = split.clone();
            split_row = split_row.child(
                div()
                    .id(el_id)
                    .role(Role::Button)
                    .test_support()
                    .pl(px(INBOX_LEAD_PADDING))
                    .pr_3p5()
                    .py_1p5()
                    .rounded(RADIUS_CHIP)
                    .bg(if active {
                        theme::bg_active_row()
                    } else {
                        theme::bg_surface()
                    })
                    .border_1()
                    .border_color(if active {
                        theme::text_secondary()
                    } else {
                        theme::border_subtle()
                    })
                    .text_xs()
                    .text_color(if active {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.inbox_state.active_split = split_clone.clone();
                            this.inbox_state.selected_row = 0;
                            this.inbox_state.rename = None;
                            this.sidebar_state.rename = None;
                            this.sidebar_state.new_workspace_draft = None;
                            this.focus_inbox(window, cx);
                            cx.notify();
                        }),
                    )
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(favorite, |el| {
                        el.child(
                            lucide_icon(icons::BOOKMARK_FILLED, 14.0).text_color(if active {
                                theme::text_primary()
                            } else {
                                theme::text_secondary()
                            }),
                        )
                    })
                    .child(label.clone().test_text(label)),
            );
        }

        if let Some(pill) = self.render_update_pill(cx) {
            split_row = split_row.child(pill);
        }

        // 2. Filter Bar (workspace splits stay; the search bar only mounts on demand)
        let unread_only = self.sidebar_state.unread_only;
        let filter_bar = self.inbox_state.is_search_visible().then(|| {
            h_flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id("inbox-filter-input")
                        .role(Role::Button)
                        .test_support()
                        .flex_1()
                        .min_w(px(180.0))
                        .px_3()
                        .py_1p5()
                        .rounded(RADIUS_CHIP)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(if self.inbox_state.filter_focused {
                            theme::accent_blue()
                        } else {
                            theme::border_subtle()
                        })
                        .text_xs()
                        .text_color(if self.inbox_state.filter_query.is_empty() {
                            theme::text_muted()
                        } else {
                            theme::text_primary()
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.inbox_state.open_search();
                                this.inbox_state.rename = None;
                                this.sidebar_state.rename = None;
                                this.sidebar_state.new_workspace_draft = None;
                                this.focus_inbox(window, cx);
                                cx.notify();
                            }),
                        )
                        .child(if self.inbox_state.filter_query.is_empty() {
                            if self.inbox_state.filter_focused {
                                "/ |".to_string()
                            } else {
                                "Filter with / or Ctrl+F...".to_string()
                            }
                        } else if self.inbox_state.filter_focused {
                            format!("/ {}|", self.inbox_state.filter_query)
                        } else {
                            format!("/ {}", self.inbox_state.filter_query)
                        }),
                )
        });

        // 3. Session Rows
        let mut rows_el = v_flex().gap_0p5();
        if filtered_rows.is_empty() {
            rows_el = rows_el.child(
                div()
                    .p_5()
                    .rounded(RADIUS_BUBBLE)
                    .bg(theme::bg_surface())
                    .text_sm()
                    .text_color(theme::text_muted())
                    .child(if !self.inbox_state.filter_query.is_empty() {
                        "No sessions match the current Inbox filter."
                    } else if unread_only {
                        "All caught up — no unread sessions in this split."
                    } else {
                        match self.inbox_state.lifecycle {
                            SessionLifecycle::Active => "No sessions in Inbox.",
                            SessionLifecycle::Done => "No Done sessions. Mark a chat Done with Alt+E.",
                            SessionLifecycle::Hibernated => "No Hibernated sessions. Hibernate a chat with Alt+H.",
                            SessionLifecycle::Dissolved => "No Dissolved sessions. Dissolve stops the agent and keeps its history.",
                        }
                    }),
            );
        } else {
            let all_keys: Vec<String> = filtered_rows
                .iter()
                .map(|r| r.session_key.clone())
                .collect();
            for (idx, row) in filtered_rows.into_iter().enumerate() {
                let is_selected = idx == selected_idx;
                let key_click = row.session_key.clone();
                let key_dismiss = row.session_key.clone();
                let keys_for_step = all_keys.clone();
                let age = if self.inbox_state.lifecycle == SessionLifecycle::Hibernated {
                    let meta = &self.sidebar_state.workspace_store.session_meta[&row.session_key];
                    let wake = meta
                        .remind_at_ms
                        .and_then(chrono::DateTime::from_timestamp_millis)
                        .map(|at| {
                            at.with_timezone(&chrono::Local)
                                .format("%a %H:%M")
                                .to_string()
                        })
                        .unwrap_or_default();
                    format!(
                        "{wake} · {}",
                        if meta.hibernate_wake_on_reply {
                            "Wake on reply"
                        } else {
                            "Stay hidden"
                        }
                    )
                } else {
                    format_relative_age(row.sort_ms, now)
                };
                let is_renaming = self
                    .inbox_state
                    .rename
                    .as_ref()
                    .is_some_and(|r| r.session_key == row.session_key);
                let rename_text = if is_renaming {
                    self.inbox_state
                        .rename
                        .as_ref()
                        .map(InlineRenameState::render_text)
                } else {
                    None
                };
                let preview_text = row
                    .reminder_note
                    .clone()
                    .or_else(|| {
                        row.preview
                            .as_deref()
                            .map(clean_inbox_preview)
                            .filter(|preview| !preview.is_empty())
                    })
                    .or_else(|| row.cwd.clone())
                    .unwrap_or_else(|| row.agent.label().to_string());

                rows_el = rows_el.child(
                    div()
                        .id(SharedString::from(format!("inbox-row-{idx}")))
                        .role(Role::Button)
                        .test_support()
                        .pl(px(INBOX_LEAD_PADDING))
                        .pr_4()
                        .py_3()
                        .rounded(RADIUS_ROW)
                        .bg(if is_selected {
                            theme::bg_active_row()
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .border_1()
                        .border_color(if is_selected {
                            theme::border_subtle()
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .hover(|s| s.bg(theme::bg_surface()))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.inbox_state.selected_row = idx;
                                this.inbox_state.step_order = keys_for_step.clone();
                                this.inbox_state.step_index = Some(idx);
                                if let Some((host, sess)) = this.host_for_session_key(&key_click) {
                                    this.open_session_on_host(host, sess, true, cx);
                                    window.focus(&this.focus.root_focus_handle, cx);
                                }
                            }),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "inbox-row-agent-{idx}"
                                        )))
                                        .test_support()
                                        .w(px(40.0))
                                        .h(px(40.0))
                                        .rounded(RADIUS_CHIP)
                                        .bg(Self::agent_color(row.agent))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_sm()
                                        .text_color(theme::bg_canvas())
                                        .child(row.agent.glyph()),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    h_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(if let Some(draft) = rename_text {
                                                            div()
                                                                .id("inbox-rename-input")
                                                                .px_1p5()
                                                                .rounded(px(6.0))
                                                                .bg(theme::bg_canvas())
                                                                .border_1()
                                                                .border_color(theme::accent_blue())
                                                                .text_sm()
                                                                .text_color(theme::text_primary())
                                                                .truncate()
                                                                .child(draft)
                                                                .into_any_element()
                                                        } else {
                                                            div()
                                                                .text_sm()
                                                                .font_weight(if row.unread {
                                                                    FontWeight::SEMIBOLD
                                                                } else {
                                                                    FontWeight::NORMAL
                                                                })
                                                                .text_color(theme::text_primary())
                                                                .truncate()
                                                                .child(row.title)
                                                                .into_any_element()
                                                        })
                                                        .when(
                                                            !matches!(self.inbox_state.active_split, InboxSplit::Workspace(_)),
                                                            |el| el.child(
                                                                div()
                                                                    .id(SharedString::from(format!("inbox-row-workspace-{idx}")))
                                                                    .test_support()
                                                                    .px_2()
                                                                    .py_0p5()
                                                                    .rounded(RADIUS_CHIP)
                                                                    .bg(theme::bg_canvas())
                                                                    .text_xs()
                                                                    .text_color(theme::text_muted())
                                                                    .child(row.workspace_name),
                                                            ),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        // Status markers lead the timestamp: a bookmark,
                                                        // or one working/unread dot widens this
                                                        // group leftward without ever moving the age
                                                        // off its fixed right-aligned column.
                                                        .child(
                                                            h_flex()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .when(row.due_reminder, |el| {
                                                                    el.child(
                                                                        div()
                                                                            .id(SharedString::from(format!("dismiss-reminder-{idx}")))
                                                                            .role(Role::Button)
                                                                            .test_support()
                                                                            .px_2()
                                                                            .py_0p5()
                                                                            .rounded(RADIUS_CHIP)
                                                                            .bg(theme::bg_canvas())
                                                                            .text_xs()
                                                                            .text_color(theme::accent_amber())
                                                                            .child("Due reminder · Dismiss")
                                                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                                                                cx.stop_propagation();
                                                                                this.sidebar_state.workspace_store.set_reminder(&key_dismiss, None, None);
                                                                                this.persist_workspace_store_if_enabled();
                                                                                this.sync_workspace_to_shared(cx);
                                                                                cx.notify();
                                                                            })),
                                                                    )
                                                                })
                                                                .when(row.waiting_for_permission, |el| {
                                                                    el.child(div().id(format!("inbox-approval-{idx}")).test_support()
                                                                        .px_2().py_0p5().rounded(RADIUS_CHIP).bg(gpui_kit::rgba(0xFBBF2418))
                                                                        .text_xs().text_color(theme::accent_amber()).child("Approval"))
                                                                })
                                                                .when(row.favorite, |el| {
                                                                    el.child(
                                                                        lucide_icon(icons::BOOKMARK_FILLED, 14.0)
                                                                            .text_color(theme::text_secondary()),
                                                                    )
                                                                })
                                                                .when(row.working || row.unread, |el| {
                                                                    el.child(
                                                                        div()
                                                                            .w(px(7.0))
                                                                            .h(px(7.0))
                                                                            .rounded(RADIUS_CHIP)
                                                                            .bg(theme::accent_blue()),
                                                                    )
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "inbox-row-age-{idx}"
                                                                )))
                                                                .test_support()
                                                                .min_w(px(INBOX_TIMESTAMP_COLUMN))
                                                                .flex_shrink_0()
                                                                .text_xs()
                                                                .text_right()
                                                                .text_color(theme::text_muted())
                                                                .child(age.clone().test_text(age)),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("inbox-row-preview-{idx}")))
                                                .test_support()
                                                .text_xs()
                                                .text_color(if row.unread {
                                                    theme::accent_blue()
                                                } else {
                                                    theme::text_muted()
                                                })
                                                .truncate()
                                                .child(preview_text.clone().test_text(preview_text)),
                                        ),
                                ),
                        ),
                );
            }
        }

        v_flex()
            .id("inbox-root")
            .key_context("Inbox")
            .flex_1()
            .h_full()
            .min_w_0()
            .bg(theme::bg_canvas())
            .when_some(self.inbox_state.focus_handle.as_ref(), |el, fh| {
                el.track_focus(fh)
            })
            .on_action(cx.listener(|this, _: &InboxNextSplit, _, cx| {
                this.cycle_inbox_split(false, cx);
            }))
            .on_action(cx.listener(|this, _: &InboxPrevSplit, _, cx| {
                this.cycle_inbox_split(true, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| {
                if this.table_modal_state.is_open()
                    || this.active_modal != ActiveModal::None
                    || this.is_sidebar_rename_mounted()
                    || this.is_sidebar_workspace_draft_mounted()
                {
                    cx.propagate();
                    return;
                }
                if this.is_inbox_rename_mounted() {
                    this.inbox_state.rename = None;
                    cx.notify();
                } else {
                    if this.inbox_state.rename.is_some() {
                        this.inbox_state.rename = None;
                    }
                    if !this.inbox_state.close_search() {
                        cx.propagate();
                    } else {
                        cx.notify();
                    }
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_inbox_keydown(ev, window, cx);
            }))
            .child(
                div()
                    .id("inbox-scroll")
                    .test_support()
                    .flex_1()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .id("inbox-content")
                            .test_support()
                            .w_full()
                            .max_w(px(960.0))
                            .mx_auto()
                            .p_5()
                            .gap_3()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_start()
                                    .gap_3()
                                    .child(split_row)
                                    .child(lifecycle_pill),
                            )
                            .when_some(filter_bar, |el, bar| el.child(bar))
                            .child(rows_el),
                    ),
            )
    }
}
