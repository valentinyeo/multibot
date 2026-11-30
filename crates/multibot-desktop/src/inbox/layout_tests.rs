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

/// Left edge of the Inbox element `id`, registered with `.test_support()`.
fn inbox_element_left(window: &gpui_kit::Window, id: &'static str) -> gpui_kit::Pixels {
    window.find(id).bounds().origin.x
}

/// Workspace split labels and session cards share one leading edge.
#[gpui_kit::test]
fn inbox_split_chip_and_card_show_one_leading_edge(cx: &mut TestAppContext) {
    let (handle, _view) = render_inbox_rows(cx, &[("lead-s1", "Leading Session", 2_000)], |v| {
        let key = v.session_key_for(&v.connection.sessions[0]);
        v.sidebar_state.workspace_store.toggle_favorite(&key);
        v.sidebar_state
            .workspace_store
            .record_session_input(&key, now_unix_ms());
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let status_lead = inbox_element_left(window, "inbox-row-unread-0");
        // `Frequent` opens the split row and carries no leading star icon.
        assert_eq!(
            inbox_text_lead(window, "Frequent  1"),
            status_lead,
            "the Frequent chip label must start on the session row leading line"
        );
    })
    .unwrap();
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

        // Newest first: `now`, then 2m, 3m, and the plain 9m card.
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
fn inbox_content_reaches_960px_on_wide_windows(cx: &mut TestAppContext) {
    let (handle, _view) = render_inbox_rows(cx, &[("wide", "Wide Inbox", 0)], |_| {});
    for width in [1280.0, 1600.0] {
        cx.simulate_window_resize(handle, gpui_kit::size(px(width), px(900.0)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let content = window.find("inbox-content").bounds();
            assert_eq!(content.size.width, px(960.0));
            let scroll = window.find("inbox-scroll").bounds();
            assert_eq!(
                content.origin.x - scroll.origin.x,
                scroll.right() - content.right()
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn inbox_workspace_badges_only_render_across_workspaces(cx: &mut TestAppContext) {
    let (handle, view) = render_inbox_rows(cx, &[("badge", "Workspace Badge", 0)], |v| {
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
        for split in [
            InboxSplit::All,
            InboxSplit::Frequent,
            InboxSplit::Favorites,
            InboxSplit::Workspace(workspace_id),
            InboxSplit::All,
        ] {
            let show_badge = !matches!(split, InboxSplit::Workspace(_));
            view.update(cx, |v, cx| {
                v.inbox_state.active_split = split;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("inbox-row-0").is_some());
            assert_eq!(
                window.try_find("inbox-row-workspace-0").is_some(),
                show_badge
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
                Some("```rust\n```\n**__** ` `"),
                Some("/srv/app"),
                "/srv/app",
            ),
            (Some("  \n\t"), None, AgentKind::Claude.label()),
            (None, Some("/srv/app"), "/srv/app"),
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
            assert!(viewport.right() + px(12.0) <= scope.left());
            assert_eq!(scope.right(), toolbar.right());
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
