use super::*;

/// Opens an Inbox window holding one session per supplied `(id, title, age_ms)`
/// triple, so leading-edge and timestamp-column assertions run against the real
/// rendered layout instead of a hand-built approximation of it. `prepare` marks
/// favorites and unread state before the first frame.
pub(super) fn render_inbox_rows(
    cx: &mut TestAppContext,
    sessions: &[(&str, &str, i64)],
    prepare: impl FnOnce(&mut MultibotView),
) -> (gpui_kit::AnyWindowHandle, Entity<MultibotView>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::apply_multibot_dark_theme(cx);
        crate::bind_multibot_keys(cx);
        crate::state::SharedAppStore::init(cx, multibot_core::MultibotSettings::default());
    });
    let rt = Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let (handle, view): (gpui_kit::AnyWindowHandle, Entity<MultibotView>) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| MultibotView::new(rt, window, cx))
        })
        .unwrap()
    });
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let now = now_unix_ms();
            v.main_surface = MainSurface::Inbox;
            v.inbox_state.lifecycle = SessionLifecycle::Active;
            v.inbox_state.active_split = InboxSplit::All;
            v.inbox_state.selected_row = 0;
            v.connection.sessions = sessions
                .iter()
                .map(|(id, title, age_ms)| SessionSummary {
                    id: (*id).into(),
                    agent: AgentKind::Claude,
                    title: (*title).into(),
                    cwd: Some("/srv/app".into()),
                    source_path: format!("/tmp/{id}.jsonl"),
                    updated_at_ms: now - age_ms,
                    ..Default::default()
                })
                .collect();
            prepare(v);
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view)
}

/// Left edge of the Inbox text that reads exactly `needle`.
fn inbox_text_lead(window: &gpui_kit::Window, needle: &str) -> gpui_kit::Pixels {
    let root = gpui_kit::ElementId::from("inbox-root");
    gpui_kit::base::test_support::texts(window)
        .into_iter()
        .find(|text| text.visible() && text.text() == needle && text.path().contains(&root))
        .unwrap_or_else(|| panic!("missing Inbox text {needle:?}"))
        .bounds()
        .origin
        .x
}

/// Opens `count` sessions so the rows overflow the Inbox scroll area.
fn many_sessions(count: usize) -> Vec<(String, String, i64)> {
    (0..count)
        .map(|idx| {
            (
                format!("many-{idx}"),
                format!("Session {idx}"),
                idx as i64 * 60_000,
            )
        })
        .collect()
}

/// Workspace split labels and session cards share one leading edge at every width,
/// even though the splits live in the fixed header and the rows in the scroll area.
#[gpui_kit::test]
fn inbox_split_chip_and_card_show_one_leading_edge(cx: &mut TestAppContext) {
    let owned = many_sessions(24);
    let sessions: Vec<(&str, &str, i64)> = owned
        .iter()
        .map(|(id, title, age)| (id.as_str(), title.as_str(), *age))
        .collect();
    let (handle, view) = render_inbox_rows(cx, &sessions, |v| {
        v.sidebar_state.mode = multibot_core::SidebarMode::Hidden;
        let key = v.session_key_for(&v.connection.sessions[0]);
        v.sidebar_state.workspace_store.toggle_favorite(&key);
        v.sidebar_state
            .workspace_store
            .record_session_input(&key, now_unix_ms());
    });
    for width in [
        360.0, 720.0, 960.0, 1238.0, 1240.0, 1242.0, 1280.0, 1600.0, 1920.0,
    ] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(700.0)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let key = view.read(cx).compute_inbox_rows(now_unix_ms())[0]
                .session_key
                .clone();
            let icon_lead = window.find(format!("inbox-icon-{key}")).bounds().origin.x;
            // `Frequent` opens the split row and carries no leading bookmark icon.
            assert_eq!(
                inbox_text_lead(window, "Frequent  1"),
                icon_lead,
                "the Frequent chip label must start on the session row leading line at {width}px"
            );
            assert_eq!(
                window.find("inbox-splits-scroll").bounds().left(),
                window.find("inbox-row-0").bounds().left(),
                "the split bar must start on the rows' leading edge at {width}px"
            );
        })
        .unwrap();
    }
}

/// Every Inbox card right-aligns its age in one fixed column. A favorite star,
/// a working dot, and an unread dot all render left of the age, so a bare card,
/// a favorited card, and a working + unread card share one timestamp right edge
/// and the ages never shift when a status marker appears.
#[gpui_kit::test]
fn inbox_row_timestamps_share_one_fixed_right_aligned_column(cx: &mut TestAppContext) {
    let (handle, _view) = render_inbox_rows(
        cx,
        &[
            ("col-plain", "Plain Card", 9 * 60_000),
            ("col-fav", "Favorited Card", 3 * 60_000),
            ("col-busy", "Working Unread Card", 2 * 60_000),
            ("col-now", "Fresh Card", 0),
        ],
        |v| {
            let fav = v.session_key_for(&v.connection.sessions[1]);
            v.sidebar_state.workspace_store.toggle_favorite(&fav);
            let busy_session = v.connection.sessions[2].clone();
            let busy = v.session_key_for(&busy_session);
            v.sidebar_state
                .workspace_store
                .toggle_session_unread(&busy, &busy_session);
            v.connection.sessions[2].working = true;
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Every row follows the same recency order, regardless of attention state.
        let ages = ["now", "2m", "3m", "9m"];
        let mut column_edges = Vec::new();
        for (idx, age) in ages.iter().enumerate() {
            let column = window.find(format!("inbox-row-age-{idx}"));
            let column_id = gpui_kit::ElementId::from(format!("inbox-row-age-{idx}"));
            let text = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .find(|t| t.visible() && t.text() == *age && t.path().contains(&column_id))
                .unwrap_or_else(|| panic!("missing rendered age {age:?} in row {idx}"));
            assert!(
                column.bounds().size.width >= px(INBOX_TIMESTAMP_COLUMN),
                "row {idx} must reserve the fixed timestamp column, got {:?}",
                column.bounds().size.width
            );
            assert_eq!(
                text.bounds().right(),
                column.bounds().right(),
                "row {idx} age {age:?} must sit flush right in its timestamp column"
            );
            column_edges.push(column.bounds().right());
        }
        assert!(
            column_edges.windows(2).all(|pair| pair[0] == pair[1]),
            "every Inbox card must end its timestamp column on one line: {column_edges:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_row_dot_is_blue_only_for_unread_sessions(cx: &mut TestAppContext) {
    let (handle, view) = render_inbox_rows(
        cx,
        &[
            ("dot-idle-read", "Idle Read", 4 * 60_000),
            ("dot-working-read", "Working Read", 3 * 60_000),
            ("dot-idle-unread", "Idle Unread", 2 * 60_000),
            ("dot-working-unread", "Working Unread", 60_000),
        ],
        |v| {
            v.connection.sessions[1].working = true;
            v.connection.sessions[2].needs_attention = true;
            v.connection.sessions[2].last_assistant_id = Some("a2".into());
            v.connection.sessions[3].working = true;
            v.connection.sessions[3].needs_attention = true;
            v.connection.sessions[3].last_assistant_id = Some("a3".into());
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let rows = view.read(cx).compute_inbox_rows(now_unix_ms());
        assert_eq!(rows.len(), 4);
        for (idx, row) in rows.iter().enumerate() {
            let expect_blue = match row.session_id.as_str() {
                "dot-idle-read" => false,
                "dot-working-read" => {
                    assert!(row.working && !row.unread, "row {idx} is working but read");
                    false
                }
                "dot-idle-unread" => {
                    assert!(row.unread && !row.working, "row {idx} is idle but unread");
                    true
                }
                "dot-working-unread" => {
                    assert!(row.working && row.unread, "row {idx} is working and unread");
                    true
                }
                other => panic!("unexpected Inbox row {other}"),
            };
            let dot_bounds = window
                .find(format!("inbox-row-dot-{idx}"))
                .bounds()
                .scale(window.scale_factor());
            let is_blue = window.painted_quads().iter().any(|quad| {
                quad.bounds == dot_bounds
                    && quad.background == gpui_kit::Background::from(theme::accent_blue())
            });
            assert_eq!(
                is_blue, expect_blue,
                "Inbox row {idx} ({}) must paint blue only when unread",
                row.session_id
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_content_reaches_1240px_on_wide_windows(cx: &mut TestAppContext) {
    let (handle, _view) = render_inbox_rows(cx, &[("wide", "Wide Inbox", 0)], |_| {});
    // The default 280px sidebar stays open, so both panels are wider than 1240px.
    for width in [1600.0, 1920.0] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(900.0)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let content = window.find("inbox-content").bounds();
            assert_eq!(content.size.width, px(1240.0));
            let scroll = window.find("inbox-scroll").bounds();
            assert_eq!(
                content.origin.x - scroll.origin.x,
                scroll.right() - content.right()
            );
        })
        .unwrap();
    }
}

/// Hovering a row shows its `agent · repo` pill in every split, with the short repo
/// name instead of the session's full working directory.
#[gpui_kit::test]
fn inbox_hover_pill_shows_agent_and_repo_in_every_split(cx: &mut TestAppContext) {
    let (handle, view) = render_inbox_rows(cx, &[("badge", "Agent Repo Pill", 0)], |v| {
        v.connection.sessions[0].cwd = Some("/home/valentin/projects/multibot".into());
        let key = v.session_key_for(&v.connection.sessions[0]);
        v.sidebar_state.workspace_store.toggle_favorite(&key);
        v.sidebar_state
            .workspace_store
            .record_session_input(&key, now_unix_ms());
    });
    cx.update_window(handle, |_, window, cx| {
        let workspace_id = view.read(cx).compute_inbox_rows(now_unix_ms())[0]
            .workspace_id
            .clone();
        let meta_id = gpui_kit::ElementId::from("inbox-row-meta-0");
        for split in [
            InboxSplit::All,
            InboxSplit::Frequent,
            InboxSplit::Favorites,
            InboxSplit::Workspace(workspace_id),
        ] {
            view.update(cx, |v, cx| {
                v.inbox_state.active_split = split.clone();
                cx.notify();
            });
            window.render_frame(cx);
            window.hover("inbox-row-0", cx);
            window.render_frame(cx);
            assert!(
                window.find("inbox-row-meta-0").visible(),
                "{split:?} must show the hover pill"
            );
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.text() == "cld · multibot" && text.path().contains(&meta_id)),
                "{split:?} hover pill must read agent · repo"
            );
            let root = gpui_kit::ElementId::from("inbox-root");
            assert!(
                texts
                    .iter()
                    .filter(|text| text.path().contains(&root))
                    .all(|text| !text.text().contains("/home/")),
                "{split:?} must never show a raw filesystem path"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_renders_clean_preview_and_falls_back_when_empty(cx: &mut TestAppContext) {
    let (handle, view) = render_inbox_rows(cx, &[("preview", "Preview Session", 0)], |_| {});
    cx.update_window(handle, |_, window, cx| {
        for (preview, cwd, expected) in [
            (
                Some("# **Ready**\nUse `code` and [docs](https://example.com)"),
                Some("/srv/app"),
                "Ready Use code and docs",
            ),
            (
                Some(
                    "Shipped [v0.1.250](https://github.com/org/multibot/releases/tag/v0.1.250) \
                     and [Remove client data](https://github.com/org/i…",
                ),
                Some("/srv/app"),
                "Shipped v0.1.250 and Remove client data…",
            ),
            (
                Some("Edited /home/inne/projects/inne-cro/src/app.rs today"),
                Some("/home/inne/projects/inne-cro"),
                "Edited app.rs today",
            ),
            (Some("```rust\n```\n**__** ` `"), Some("/srv/app"), "app"),
            (Some("  \n\t"), None, AgentKind::Claude.label()),
            (None, Some("/srv/app"), "app"),
            (None, Some("/home/valentin/projects/multibot/"), "multibot"),
        ] {
            view.update(cx, |v, cx| {
                v.connection.sessions[0].last_assistant_preview = preview.map(str::to_string);
                v.connection.sessions[0].cwd = cwd.map(str::to_string);
                cx.notify();
            });
            window.render_frame(cx);
            let preview_id = gpui_kit::ElementId::from("inbox-row-preview-0");
            let texts = gpui_kit::base::test_support::texts(window);
            let text = texts
                .iter()
                .find(|text| text.visible() && text.path().contains(&preview_id))
                .expect("rendered Inbox preview");
            assert_eq!(text.text(), expected);
            assert!(!text.text().contains("**"));
            assert!(!text.text().contains('`'));
            assert!(!text.text().contains("]("), "link syntax leaked: {}", text.text());
            assert!(!text.text().contains('/'), "path leaked: {}", text.text());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_rows_are_38px_with_inline_previews_and_16px_favicons(cx: &mut TestAppContext) {
    let (handle, view) = render_inbox_rows(
        cx,
        &[
            (
                "compact",
                "A long session title that must never wrap onto another line",
                0,
            ),
            ("second", "Second session", 1_000),
        ],
        |v| {
            v.sidebar_state.mode = multibot_core::SidebarMode::Hidden;
            for session in &mut v.connection.sessions {
                session.last_assistant_preview =
                    Some("A long preview\nwith more text than fits on a narrow window".into());
            }
            let session = v.connection.sessions[0].clone();
            let key = v.session_key_for(&session);
            v.sidebar_state
                .workspace_store
                .toggle_session_unread(&key, &session);
        },
    );
    for width in [420.0, 720.0, 1280.0] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(700.0)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let keys: Vec<_> = view
                .read(cx)
                .compute_inbox_rows(now_unix_ms())
                .into_iter()
                .map(|row| row.session_key)
                .collect();
            for (idx, key) in keys.iter().enumerate() {
                let row = window.find(format!("inbox-row-{idx}")).bounds();
                let icon = window.find(format!("inbox-icon-{key}")).bounds();
                let title = window.find(format!("inbox-row-title-{idx}")).bounds();
                let preview = window.find(format!("inbox-row-preview-{idx}")).bounds();
                let age = window.find(format!("inbox-row-age-{idx}")).bounds();
                assert_eq!(row.size.height, px(38.0));
                assert_eq!(icon.size, gpui_kit::size(px(16.0), px(16.0)));
                assert_eq!(icon.center().y, row.center().y);
                assert_eq!(title.center().y, row.center().y);
                assert_eq!(preview.center().y, row.center().y);
                assert!(preview.size.width > px(0.0));
                assert!(icon.right() <= title.left());
                assert!(title.right() <= preview.left());
                assert!(preview.right() <= age.left());
                assert!(age.right() <= row.right());
                assert!(window.try_find(format!("inbox-row-agent-{idx}")).is_none());
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn inbox_single_line_splits_reserve_scope_clearance_at_narrow_widths(cx: &mut TestAppContext) {
    let (handle, _view) = render_inbox_rows(
        cx,
        &[
            ("scope-a", "A", 0),
            ("scope-b", "B", 0),
            ("scope-c", "C", 0),
        ],
        |v| {
            v.sidebar_state.mode = multibot_core::SidebarMode::Hidden;
            for (idx, session) in v.connection.sessions.iter().enumerate() {
                let key = v.session_key_for(session);
                let store = &mut v.sidebar_state.workspace_store;
                let workspace = store
                    .create_workspace(&format!("Long workspace name {idx}"), None)
                    .unwrap();
                store.assign_session_workspace(&key, &workspace.id);
                store.toggle_favorite(&key);
                store.record_session_input(&key, now_unix_ms());
            }
        },
    );
    for width in [360.0, 520.0, 720.0] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(700.0)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let toolbar = window.find("inbox-toolbar").bounds();
            let viewport = window.find("inbox-splits-scroll").bounds();
            let splits = window.find("inbox-splits").bounds();
            let scope = window.find("inbox-lifecycle-pill").bounds();
            assert_eq!(toolbar.size.height, px(32.0));
            assert_eq!(splits.size.height, px(32.0));
            assert!(viewport.size.width > px(0.0));
            assert!(viewport.right() + px(INBOX_SCOPE_GAP) <= scope.left());
            assert_eq!(scope.right(), toolbar.right() - px(INBOX_SCOPE_MARGIN));
            assert_eq!(scope.top(), toolbar.top());
            for id in [
                "inbox-split-frequent",
                "inbox-tab-all",
                "inbox-split-favorites",
                "inbox-split-ws-0",
                "inbox-split-ws-1",
                "inbox-split-ws-2",
            ] {
                let pill = window.find(id).bounds();
                assert!(
                    (f32::from(pill.center().y - splits.center().y)).abs() <= 1.0,
                    "{id} must not wrap"
                );
                assert!(pill.size.height <= px(32.0));
            }
            window.click("inbox-lifecycle-pill", cx);
            window.render_frame(cx);
            let menu = window.find("inbox-lifecycle-menu");
            assert!(menu.visible());
            assert!(menu.bounds().top() >= scope.bottom());
            assert_eq!(menu.bounds().right(), scope.right());
            window.click("inbox-lifecycle-pill", cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn inbox_uses_shared_favicon_overrides_repo_icon_and_missing_file_fallback(
    cx: &mut TestAppContext,
) {
    let dir = std::env::temp_dir().join(format!("multibot-inbox-favicons-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("red.png");
    std::fs::write(&source, include_bytes!("../test_fixtures/favicon-red.png")).unwrap();
    let (handle, view) = render_inbox_rows(cx, &[("favicon", "Favicon session", 0)], |_| {});
    cx.update_window(handle, |_, window, cx| {
        let (key, workspace) = view.update(cx, |v, _| {
            let key = v.session_key_for(&v.connection.sessions[0]);
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("Icons", None)
                .unwrap()
                .id;
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &workspace);
            v.sidebar_state.favicon_dir_override = Some(dir.join("cache"));
            (key, workspace)
        });
        let image_id = format!("inbox-favicon-{key}");
        let icon_id = format!("inbox-icon-{key}");
        window.render_frame(cx);
        assert!(window.try_find(image_id.clone()).is_none());
        assert_eq!(
            window.find(icon_id.clone()).bounds().size,
            gpui_kit::size(px(16.0), px(16.0))
        );
        view.update(cx, |v, cx| {
            v.apply_workspace_favicon_file(&workspace, &source, cx)
                .unwrap()
        });
        window.render_frame(cx);
        assert_eq!(
            window.find(image_id.clone()).bounds().size,
            gpui_kit::size(px(16.0), px(16.0))
        );
        view.update(cx, |v, cx| {
            v.apply_session_favicon_file(&key, &source, cx).unwrap();
            v.clear_workspace_favicon(&workspace, cx);
        });
        window.render_frame(cx);
        assert!(window.find(image_id.clone()).visible());
        view.update(cx, |v, cx| v.clear_session_favicon(&key, cx));
        window.render_frame(cx);
        assert!(window.try_find(image_id.clone()).is_none());
        view.update(cx, |v, cx| {
            let hash = "a".repeat(64);
            let name = multibot_core::favicons::repo_favicon_filename(&hash).unwrap();
            v.connection.sessions[0].repo_favicon_hash = Some(hash);
            v.sidebar_state.favicon_paths.insert(name, source.clone());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find(image_id.clone()).visible());
        view.update(cx, |v, cx| {
            v.sidebar_state
                .workspace_store
                .set_session_favicon(&key, Some("missing.png".into()));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window.try_find(image_id).is_none(),
            "a missing explicit override must not use the repo icon"
        );
        assert!(window.find(icon_id).visible());
    })
    .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// The scope dropdown floats in the panel's top-right corner, outside the split bar.
/// At every width the splits start on the rows' leading edge and run all the way to
/// the dropdown, never underneath it.
#[gpui_kit::test]
fn inbox_scope_floats_top_right_outside_full_width_splits(cx: &mut TestAppContext) {
    let owned = many_sessions(24);
    let sessions: Vec<(&str, &str, i64)> = owned
        .iter()
        .map(|(id, title, age)| (id.as_str(), title.as_str(), *age))
        .collect();
    let (handle, _view) = render_inbox_rows(cx, &sessions, |v| {
        v.sidebar_state.mode = multibot_core::SidebarMode::Hidden;
    });
    for width in [360.0, 720.0, 960.0, 1280.0, 1400.0, 1600.0, 1920.0, 2560.0] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(700.0)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // `inbox-scroll` spans the whole Inbox panel, edge to edge.
            let root = window.find("inbox-scroll").bounds();
            let content = window.find("inbox-content").bounds();
            let viewport = window.find("inbox-splits-scroll").bounds();
            let row = window.find("inbox-row-0").bounds();
            let scope = window.find("inbox-lifecycle-pill").bounds();
            assert_eq!(scope.right(), root.right() - px(INBOX_SCOPE_MARGIN));
            assert_eq!(scope.top(), viewport.top(), "dropdown shares the split row");
            assert_eq!(viewport.left(), row.left());
            assert_eq!(
                viewport.right(),
                scope.left() - px(INBOX_SCOPE_GAP),
                "splits run all the way to the dropdown at {width}px"
            );
            let gutter = (f32::from(root.size.width) - INBOX_CONTENT_MAX_WIDTH) / 2.0;
            if gutter >= INBOX_SCOPE_SLOT {
                assert!(
                    viewport.right() > row.right(),
                    "splits are not capped at the rows width at {width}px"
                );
                assert!(
                    scope.left() >= content.right(),
                    "the dropdown floats outside the rows column at {width}px"
                );
            }
        })
        .unwrap();
    }
}

/// On a 1920px display the rows sit in a centered 1240px column, and the split bar
/// starts on the rows' leading edge but runs past the rows' right edge all the way to
/// the scope dropdown, so a long workspace pill like "Multiprompt" is never clipped
/// while empty space sits beside it.
#[gpui_kit::test]
fn inbox_wide_splits_run_to_scope_slot_and_rows_center_at_1240px(cx: &mut TestAppContext) {
    let names = ["Multiprompt", "Hypertask", "Multibot", "Inne"];
    let owned = many_sessions(names.len());
    let sessions: Vec<(&str, &str, i64)> = owned
        .iter()
        .map(|(id, title, age)| (id.as_str(), title.as_str(), *age))
        .collect();
    let (handle, _view) = render_inbox_rows(cx, &sessions, |v| {
        v.sidebar_state.mode = multibot_core::SidebarMode::Hidden;
        for (idx, session) in v.connection.sessions.clone().iter().enumerate() {
            let key = v.session_key_for(session);
            let store = &mut v.sidebar_state.workspace_store;
            let workspace = store.create_workspace(names[idx], None).unwrap();
            store.assign_session_workspace(&key, &workspace.id);
            store.record_session_input(&key, now_unix_ms());
        }
    });
    cx.simulate_window_resize(handle, gpui_kit::size(px(1920.0), px(900.0)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let root = window.find("inbox-scroll").bounds();
        let content = window.find("inbox-content").bounds();
        let viewport = window.find("inbox-splits-scroll").bounds();
        let row = window.find("inbox-row-0").bounds();
        let scope = window.find("inbox-lifecycle-pill").bounds();

        // Rows: one centered 1240px column with 20px padding on each side.
        assert_eq!(content.size.width, px(INBOX_CONTENT_MAX_WIDTH));
        assert_eq!(
            content.left() - root.left(),
            root.right() - content.right(),
            "the rows column is centered"
        );
        assert_eq!(row.left(), content.left() + px(INBOX_CONTENT_PADDING));
        assert_eq!(row.right(), content.right() - px(INBOX_CONTENT_PADDING));

        // Splits: rows' leading edge to the scope slot, wider than the rows themselves.
        assert_eq!(viewport.left(), row.left());
        assert_eq!(viewport.right(), scope.left() - px(INBOX_SCOPE_GAP));
        assert_eq!(scope.right(), root.right() - px(INBOX_SCOPE_MARGIN));
        assert!(
            viewport.size.width > row.size.width,
            "splits must not be capped at the rows width: {:?} vs {:?}",
            viewport.size.width,
            row.size.width
        );

        // Every workspace pill, "Multiprompt" included, renders whole inside the bar.
        for idx in 0..names.len() {
            let pill = window.find(format!("inbox-split-ws-{idx}")).bounds();
            assert!(
                pill.left() >= viewport.left() && pill.right() <= viewport.right(),
                "workspace pill {idx} must fit inside the split bar: {pill:?} vs {viewport:?}"
            );
        }
    })
    .unwrap();
}

fn hourly_proactive() -> multibot_proto::ProactiveConfig {
    multibot_proto::ProactiveConfig {
        enabled: true,
        interval_mins: 60,
        goal: String::new(),
        last_run_ms: None,
        next_run_ms: None,
    }
}

#[gpui_kit::test]
fn proactive_inbox_rows_show_a_bare_clock_and_the_split_filters_to_them(cx: &mut TestAppContext) {
    let (handle, view) = render_inbox_rows(
        cx,
        &[("manual", "Manual", 0), ("watcher", "Watcher", 60_000)],
        |v| v.connection.sessions[1].proactive = Some(hourly_proactive()),
    );
    cx.update_window(handle, |_, window, cx| {
        let rows = view.read(cx).compute_inbox_rows(now_unix_ms());
        assert_eq!(rows[1].session_id, "watcher");
        assert!(window.try_find("inbox-row-proactive-0").is_none());
        let clock = window.find("inbox-row-proactive-1");
        assert!(clock.visible());
        assert!(clock.bounds().size.width < px(16.0), "only the clock, no label");
        let row_id = gpui_kit::ElementId::from("inbox-row-1");
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .filter(|text| text.path().contains(&row_id))
                .all(|text| text.text() != "1h"),
            "the cadence belongs in the chat header only"
        );

        window.click("inbox-split-proactive", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.inbox_state.active_split, InboxSplit::Proactive);
        let ids: Vec<_> = v
            .compute_inbox_rows(now_unix_ms())
            .into_iter()
            .map(|row| row.session_id)
            .collect();
        assert_eq!(ids, ["watcher"]);
        assert!(window.try_find("inbox-row-proactive-0").is_some());
        assert!(window.try_find("inbox-row-1").is_none());
    })
    .unwrap();
}

/// Every title takes one fixed column so every inline preview starts on one straight
/// gridline, and bookmarks, status dots and ages sit in fixed right-edge columns no
/// matter which chips (Approval, worker count) a row carries.
#[gpui_kit::test]
fn inbox_titles_previews_and_right_columns_share_gridlines(cx: &mut TestAppContext) {
    let (handle, view) = render_inbox_rows(
        cx,
        &[
            ("grid-a", "A", 0),
            (
                "grid-b",
                "A very long session title that has to truncate before the preview",
                60_000,
            ),
            ("grid-c", "Medium title", 2 * 60_000),
            ("grid-d", "Due", 3 * 60_000),
            ("grid-e", "Plain", 4 * 60_000),
        ],
        |v| {
            v.sidebar_state.mode = multibot_core::SidebarMode::Hidden;
            for session in &mut v.connection.sessions {
                session.last_assistant_preview = Some("Shipped the fix and pushed it.".into());
            }
            v.connection.sessions[0].subworkers = vec![
                multibot_proto::SubworkerInfo {
                    pid: 1,
                    label: "worker one".into(),
                    ..Default::default()
                },
                multibot_proto::SubworkerInfo {
                    pid: 2,
                    label: "worker two".into(),
                    ..Default::default()
                },
            ];
            v.connection.sessions[1].waiting_for_permission = true;
            v.connection.sessions[4].proactive = Some(hourly_proactive());
            let fav = v.session_key_for(&v.connection.sessions[1]);
            v.sidebar_state.workspace_store.toggle_favorite(&fav);
            let unread_session = v.connection.sessions[2].clone();
            let unread = v.session_key_for(&unread_session);
            v.sidebar_state
                .workspace_store
                .toggle_session_unread(&unread, &unread_session);
            let due = v.session_key_for(&v.connection.sessions[3]);
            v.sidebar_state.workspace_store.set_reminder(
                &due,
                Some(now_unix_ms() - 1_000),
                Some("Check the build"),
            );
        },
    );
    for width in [720.0, 1280.0] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(700.0)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let rows = view.read(cx).compute_inbox_rows(now_unix_ms());
            assert_eq!(rows.len(), 5);
            assert!(window.try_find("inbox-row-unread-0").is_none(), "no left gray dot");
            let edges = |prefix: &str| -> Vec<(gpui_kit::Pixels, gpui_kit::Pixels)> {
                (0..rows.len())
                    .map(|idx| {
                        let bounds = window.find(format!("{prefix}-{idx}")).bounds();
                        (bounds.left(), bounds.right())
                    })
                    .collect()
            };
            for prefix in [
                "inbox-row-title",
                "inbox-row-bookmark",
                "inbox-row-dot",
                "inbox-row-age",
            ] {
                let columns = edges(prefix);
                assert!(
                    columns.windows(2).all(|pair| pair[0] == pair[1]),
                    "{prefix} must sit in one fixed column at {width}px: {columns:?}"
                );
            }
            let title_width = window.find("inbox-row-title-0").bounds().size.width;
            assert_eq!(title_width, px(INBOX_TITLE_COLUMN));
            let previews: Vec<_> = edges("inbox-row-preview")
                .into_iter()
                .map(|(left, _)| left)
                .collect();
            assert!(
                previews.windows(2).all(|pair| pair[0] == pair[1]),
                "every preview must start on one gridline at {width}px: {previews:?}"
            );
            for (idx, row) in rows.iter().enumerate() {
                let preview = window.find(format!("inbox-row-preview-{idx}")).bounds();
                let title = window.find(format!("inbox-row-title-{idx}")).bounds();
                assert!(title.right() <= preview.left());
                assert!(preview.size.width > px(0.0), "row {idx} keeps a visible preview");
                let clock = window.try_find(format!("inbox-row-proactive-{idx}"));
                assert_eq!(clock.is_some(), row.proactive.is_some());
                if let Some(clock) = clock {
                    assert!(
                        clock.bounds().right()
                            <= window.find(format!("inbox-row-bookmark-{idx}")).bounds().left()
                    );
                }
                let workers = window.try_find(format!("inbox-row-workers-{idx}"));
                assert_eq!(workers.is_some(), row.subworker_count > 0);
                if row.subworker_count > 0 {
                    let workers_id = gpui_kit::ElementId::from(format!("inbox-row-workers-{idx}"));
                    assert!(
                        gpui_kit::base::test_support::texts(window)
                            .iter()
                            .any(|text| text.text() == "2" && text.path().contains(&workers_id)),
                        "row {idx} shows the bare worker count"
                    );
                    assert!(
                        workers.unwrap().bounds().right()
                            <= window.find(format!("inbox-row-bookmark-{idx}")).bounds().left()
                    );
                }
            }
        })
        .unwrap();
    }
}
