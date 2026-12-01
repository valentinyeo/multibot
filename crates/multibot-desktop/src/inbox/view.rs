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
        let (filtered_rows, pending_updates) = self.inbox_display_rows_for(&active_split, now);
        let all_keys: Vec<String> = filtered_rows
            .iter()
            .map(|r| r.session_key.clone())
            .collect();
        let selected_idx = self.inbox_state.selected_index(&all_keys);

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
            .w(px(INBOX_SCOPE_WIDTH))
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
                    .w_full()
                    .h(px(32.0))
                    .whitespace_nowrap()
                    .justify_between()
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
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(lucide_icon(icons::INBOX, 14.0))
                            .child(label.clone().test_text(label)),
                    )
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
            .id("inbox-splits")
            .test_support()
            .h(px(32.0))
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
                    .flex_shrink_0()
                    .h(px(32.0))
                    .whitespace_nowrap()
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

        let done_working = inputs
            .iter()
            .filter(|input| {
                (input.summary.working || !input.summary.subworkers.is_empty())
                    && self.sidebar_state.workspace_store.session_lifecycle(
                        &input.key,
                        input.summary,
                        now,
                    ) == SessionLifecycle::Done
            })
            .count();
        if done_working > 0 && self.inbox_state.lifecycle != SessionLifecycle::Done {
            let label = format!("Done · {done_working} working");
            split_row = split_row.child(
                h_flex()
                    .id("inbox-done-working-pill")
                    .role(Role::Button)
                    .test_support()
                    .flex_shrink_0()
                    .h(px(32.0))
                    .whitespace_nowrap()
                    .items_center()
                    .gap_1p5()
                    .px_3()
                    .rounded(RADIUS_CHIP)
                    .border_1()
                    .border_color(theme::border_subtle())
                    .hover(|s| s.bg(theme::bg_hover()))
                    .text_xs()
                    .text_color(theme::text_muted())
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(RADIUS_CHIP)
                            .bg(theme::accent_blue()),
                    )
                    .child(label.clone().test_text(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.open_lifecycle_view(SessionLifecycle::Done, window, cx);
                            cx.stop_propagation();
                        }),
                    ),
            );
        }

        if let Some(pill) = self.render_update_pill(cx) {
            split_row = split_row.child(pill);
        }

        let refresh_pill = (pending_updates > 0).then(|| {
            let label = format!(
                "{pending_updates} {} · Press R to refresh",
                if pending_updates == 1 { "update" } else { "updates" }
            );
            h_flex().justify_center().child(
                div()
                    .id("inbox-refresh-pill")
                    .role(Role::Button)
                    .test_support()
                    .px_3()
                    .py_1()
                    .rounded(RADIUS_CHIP)
                    .bg(theme::bg_surface())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .hover(|s| s.bg(theme::bg_hover()))
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .cursor_pointer()
                    .child(label.clone().test_text(label))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.refresh_inbox_order(cx);
                            this.focus_inbox(window, cx);
                        }),
                    ),
            )
        });
        let notice = self.notice.clone().map(|note| {
            div()
                .id("inbox-notice")
                .test_support()
                .pl(px(INBOX_LEAD_PADDING))
                .text_xs()
                .text_color(theme::text_muted())
                .child(note.clone().test_text(note))
        });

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
        let needs_you_count = if self.inbox_state.lifecycle == SessionLifecycle::Active {
            filtered_rows.iter().take_while(|row| row.needs_you).count()
        } else {
            0
        };
        let row_count = filtered_rows.len();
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
            let age_column = if self.inbox_state.lifecycle == SessionLifecycle::Hibernated {
                INBOX_HIBERNATED_TIMESTAMP_COLUMN
            } else {
                INBOX_TIMESTAMP_COLUMN
            };
            for (idx, row) in filtered_rows.into_iter().enumerate() {
                if needs_you_count > 0 && (idx == 0 || idx == needs_you_count) {
                    let (id, label, count) = if idx == 0 {
                        ("inbox-needs-you", "Needs You", needs_you_count)
                    } else {
                        (
                            "inbox-everything-else",
                            "Everything Else",
                            row_count - needs_you_count,
                        )
                    };
                    rows_el = rows_el.child(
                        h_flex()
                            .id(id)
                            .test_support()
                            .items_center()
                            .gap_2()
                            .pl(px(INBOX_LEAD_PADDING))
                            .pt_3()
                            .pb_1()
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(label.test_text(label))
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded(RADIUS_CHIP)
                                    .bg(theme::bg_surface())
                                    .text_color(theme::text_muted())
                                    .child(count.to_string()),
                            ),
                    );
                }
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
                    .as_deref()
                    .map(inbox_preview_text)
                    .filter(|preview| !preview.is_empty())
                    .or_else(|| {
                        row.preview
                            .as_deref()
                            .map(inbox_preview_text)
                            .filter(|preview| !preview.is_empty())
                    })
                    .or_else(|| {
                        row.cwd
                            .as_deref()
                            .map(str::trim)
                            .filter(|cwd| !cwd.is_empty())
                            .map(|cwd| path_leaf(cwd).to_string())
                    })
                    .unwrap_or_else(|| row.agent.label().to_string());
                let agent_repo = session_subtitle(row.agent, row.cwd.as_deref(), None);

                rows_el = rows_el.child(
                    h_flex()
                        .id(SharedString::from(format!("inbox-row-{idx}")))
                        .role(Role::Button)
                        .test_support()
                        .group("inbox-row")
                        .w_full()
                        .min_w_0()
                        .h(px(INBOX_ROW_HEIGHT))
                        .flex_shrink_0()
                        .items_center()
                        .gap_2()
                        .pl(px(INBOX_LEAD_PADDING))
                        .pr_4()
                        .rounded(RADIUS_ROW)
                        .whitespace_nowrap()
                        .line_height(px(20.0))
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
                                this.inbox_state.select_row(idx, &keys_for_step);
                                this.inbox_state.step_order = keys_for_step.clone();
                                this.inbox_state.step_index = Some(idx);
                                if let Some((host, sess)) = this.host_for_session_key(&key_click) {
                                    this.open_session_on_host(host, sess, true, cx);
                                    window.focus(&this.focus.root_focus_handle, cx);
                                }
                            }),
                        )
                        .child(self.render_session_favicon(&row.session_key, row.agent, "inbox"))
                        // Fixed title column: every preview starts on one vertical gridline.
                        .child(if let Some(draft) = rename_text {
                            div()
                                .id("inbox-rename-input")
                                .w(px(INBOX_TITLE_COLUMN))
                                .flex_shrink_0()
                                .min_w_0()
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
                                .id(format!("inbox-row-title-{idx}"))
                                .test_support()
                                .w(px(INBOX_TITLE_COLUMN))
                                .flex_shrink_0()
                                .min_w_0()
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
                        .child(
                            h_flex()
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .child(
                                    div()
                                        .id(format!("inbox-row-preview-{idx}"))
                                        .test_support()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .truncate()
                                        .child(preview_text.clone().test_text(preview_text)),
                                )
                                // The agent + repo pill overlays the preview tail on hover, so
                                // showing it never shifts the preview or the right columns.
                                .child(
                                    h_flex()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .right_0()
                                        .items_center()
                                        .child(
                                            div()
                                                .id(format!("inbox-row-meta-{idx}"))
                                                .test_support()
                                                .max_w(px(160.0))
                                                .min_w_0()
                                                .px_1p5()
                                                .rounded(RADIUS_CHIP)
                                                .bg(theme::bg_surface())
                                                .border_1()
                                                .border_color(theme::border_subtle())
                                                .text_size(px(10.5))
                                                .line_height(px(16.0))
                                                .text_color(theme::text_muted())
                                                .truncate()
                                                .invisible()
                                                .group_hover("inbox-row", |s| s.visible())
                                                .child(agent_repo.clone().test_text(agent_repo)),
                                        ),
                                ),
                        )
                        // Right edge: variable chips first, then fixed bookmark, dot and age
                        // columns that line up on every row.
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap_1p5()
                                .when(row.due_reminder, |el| {
                                    el.child(
                                        div()
                                            .id(format!("dismiss-reminder-{idx}"))
                                            .role(Role::Button)
                                            .test_support()
                                            .px_2()
                                            .rounded(RADIUS_CHIP)
                                            .text_xs()
                                            .text_color(theme::accent_amber())
                                            .child("Dismiss")
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.sidebar_state
                                                        .workspace_store
                                                        .set_reminder(&key_dismiss, None, None);
                                                    this.persist_workspace_store_if_enabled();
                                                    this.sync_workspace_to_shared(cx);
                                                    cx.notify();
                                                }),
                                            ),
                                    )
                                })
                                .when(row.waiting_for_permission, |el| {
                                    el.child(
                                        div()
                                            .id(format!("inbox-approval-{idx}"))
                                            .test_support()
                                            .px_2()
                                            .rounded(RADIUS_CHIP)
                                            .bg(gpui_kit::rgba(0xFBBF2418))
                                            .text_xs()
                                            .text_color(theme::accent_amber())
                                            .child("Approval"),
                                    )
                                })
                                .when(row.subworker_count > 0, |el| {
                                    let workers = row.subworker_count.to_string();
                                    el.child(
                                        h_flex()
                                            .id(format!("inbox-row-workers-{idx}"))
                                            .test_support()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                lucide_icon(icons::BOT, 13.0)
                                                    .text_color(theme::text_muted()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme::text_secondary())
                                                    .child(workers.clone().test_text(workers)),
                                            ),
                                    )
                                })
                                .child(
                                    h_flex()
                                        .id(format!("inbox-row-bookmark-{idx}"))
                                        .test_support()
                                        .flex_shrink_0()
                                        .w(px(INBOX_BOOKMARK_COLUMN))
                                        .h(px(INBOX_BOOKMARK_COLUMN))
                                        .items_center()
                                        .justify_center()
                                        .when(row.favorite, |el| {
                                            el.child(
                                                lucide_icon(icons::BOOKMARK_FILLED, 14.0)
                                                    .text_color(theme::text_secondary()),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .id(format!("inbox-row-dot-{idx}"))
                                        .test_support()
                                        .flex_shrink_0()
                                        .w(px(INBOX_DOT_COLUMN))
                                        .h(px(INBOX_DOT_COLUMN))
                                        .rounded(RADIUS_CHIP)
                                        .when(row.working || row.unread, |el| {
                                            el.bg(theme::accent_blue())
                                        }),
                                )
                                .child(
                                    div()
                                        .id(format!("inbox-row-age-{idx}"))
                                        .test_support()
                                        .w(px(age_column))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_right()
                                        .text_color(theme::text_muted())
                                        .truncate()
                                        .child(age.clone().test_text(age)),
                                ),
                        ),
                );
            }
        }

        // The header spans the whole panel. A zero-basis spacer mirrors the rows' centered
        // gutter, so the splits start on the rows' leading edge and run to the floating
        // scope dropdown in the top-right corner, never underneath it.
        let header = div()
            .w_full()
            .flex_shrink_0()
            .pt(px(INBOX_CONTENT_PADDING))
            .pl(px(INBOX_CONTENT_PADDING))
            .child(
                h_flex()
                    .id("inbox-toolbar")
                    .test_support()
                    .w_full()
                    .h(px(32.0))
                    .items_center()
                    .child(div().flex_1().min_w_0())
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(px(INBOX_SPLITS_BASIS))
                            .min_w_0()
                            .child(
                                div()
                                    .id("inbox-splits-scroll")
                                    .test_support()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_x_scroll()
                                    .child(split_row),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(INBOX_SCOPE_SLOT))
                            .pl(px(INBOX_SCOPE_GAP))
                            .pr(px(INBOX_SCOPE_MARGIN))
                            .child(lifecycle_pill),
                    ),
            );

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
            .child(header)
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
                            .max_w(px(INBOX_CONTENT_MAX_WIDTH))
                            .mx_auto()
                            .px(px(INBOX_CONTENT_PADDING))
                            .pt_3()
                            .pb(px(INBOX_CONTENT_PADDING))
                            .gap_3()
                            .when_some(filter_bar, |el, bar| el.child(bar))
                            .when_some(notice, |el, notice| el.child(notice))
                            .when_some(refresh_pill, |el, pill| el.child(pill))
                            .child(rows_el),
                    ),
            )
    }
}
