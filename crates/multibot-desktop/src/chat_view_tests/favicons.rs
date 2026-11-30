use super::*;

#[gpui_kit::test]
fn chat_session_favicons_follow_shared_resolution_on_all_surfaces(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("multibot-chat-favicons-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let red = dir.join("red.png");
    let blue = dir.join("blue.png");
    std::fs::write(&red, include_bytes!("../test_fixtures/favicon-red.png")).unwrap();
    std::fs::write(&blue, include_bytes!("../test_fixtures/favicon-blue.png")).unwrap();
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let bot = SessionSummary {
            id: "bot".into(),
            title: "Helper".into(),
            agent: AgentKind::Codex,
            ..Default::default()
        };
        let source = SessionSummary {
            id: "source".into(),
            title: "Source".into(),
            ..Default::default()
        };
        let key = canonical_session_key("host-b", bot.agent, &bot.id);
        let url = crate::mention_picker::mention_url(&key);
        let workspace_id = view.update(cx, |v, cx| {
            v.connection.host_sessions = vec![
                ("host-a".into(), source.clone()),
                ("host-b".into(), bot.clone()),
            ];
            v.selection.selected_session = Some(bot.clone());
            v.selection.selected_session_host = Some("host-b".into());
            v.sidebar_state.favicon_dir_override = Some(dir.join("cache"));
            let workspace = v
                .sidebar_state
                .workspace_store
                .create_workspace("Icons", None)
                .unwrap();
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &workspace.id);
            v.set_sidebar_mode_synced(multibot_core::SidebarMode::Hidden, cx);
            workspace.id
        });

        // Exercise both uploaded icons and automatic repository icons through the same surfaces.
        for stage in 0..8 {
            view.update(cx, |v, cx| match stage {
                1 => v
                    .apply_workspace_favicon_file(&workspace_id, &red, cx)
                    .unwrap(),
                2 => v.apply_session_favicon_file(&key, &blue, cx).unwrap(),
                3 => v.clear_session_favicon(&key, cx),
                4 => v.clear_workspace_favicon(&workspace_id, cx),
                5 | 7 => {
                    v.sidebar_state
                        .workspace_store
                        .set_session_favicon(&key, Some("missing.png".into()));
                    v.refresh_favicon_paths(cx);
                    cx.notify();
                }
                6 => {
                    let hash = multibot_core::favicons::favicon_sha256_hex(include_bytes!(
                        "../test_fixtures/favicon-red.png"
                    ));
                    let name = multibot_core::favicons::repo_favicon_filename(&hash).unwrap();
                    std::fs::copy(&red, dir.join("cache").join(name)).unwrap();
                    v.connection.host_sessions[1].1.repo_favicon_hash = Some(hash.clone());
                    v.selection
                        .selected_session
                        .as_mut()
                        .unwrap()
                        .repo_favicon_hash = Some(hash);
                    v.clear_session_favicon(&key, cx);
                }
                _ => {}
            });
            let has_icon = (1..=3).contains(&stage) || stage == 6;
            for role in [MessageRole::User, MessageRole::Assistant] {
                for with_blocks in [false, true] {
                    view.update(cx, |v, cx| {
                        let text = "Before @Helper{bot} after.\n\n@Offline{gone}";
                        v.history.messages = vec![ChatMessage {
                            id: format!("favicon-{stage}-{role:?}-{with_blocks}"),
                            role,
                            text: text.into(),
                            blocks: if with_blocks {
                                vec![MessageBlock::Text { text: text.into() }]
                            } else {
                                vec![]
                            },
                            ..Default::default()
                        }];
                        v.inputs.prompt_input.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                        cx.notify();
                    });
                    window.render_frame(cx);
                    for key in ["@", "h", "e", "l"] {
                        window.press(key, cx);
                    }
                    window.render_frame(cx);
                    assert!(
                        view.read(cx).mention_picker_state.is_open(),
                        "picker closed at stage {stage}, {role:?}, blocks={with_blocks}, input={:?}",
                        view.read(cx).inputs.prompt_input.read(cx).value(),
                    );
                    assert!(window.find("mention-picker").visible());
                    for (prefix, size) in [
                        ("chat-mention", 14.0),
                        ("mention-picker", 16.0),
                        ("header", 16.0),
                    ] {
                        let id = SharedString::from(format!("{prefix}-favicon-{key}"));
                        if has_icon {
                            let bounds = window.find(id).bounds();
                            assert_eq!(bounds.size, gpui_kit::size(px(size), px(size)));
                            assert!(
                                window
                                    .find(SharedString::from(format!("{prefix}-favicon-{key}")))
                                    .visible()
                            );
                            if prefix == "chat-mention" {
                                let mention = window.find(SharedString::from(url.clone())).bounds();
                                assert!(
                                    (f32::from(bounds.center().y - mention.center().y)).abs()
                                        <= 1.0
                                );
                            } else if prefix == "header" {
                                let title = window.find("header-title-text").bounds();
                                let pill = window.find("header-title-pill").bounds();
                                assert!(bounds.right() < title.left());
                                assert!(
                                    (f32::from(bounds.center().y - title.center().y)).abs() <= 1.0
                                );
                                assert!(
                                    (f32::from(
                                        (bounds.left() + title.right()) / 2.0 - pill.center().x
                                    ))
                                    .abs()
                                        <= 1.0
                                );
                            }
                        } else {
                            assert!(window.try_find(id).is_none());
                        }
                    }
                    let painted = gpui_kit::base::test_support::texts(window);
                    assert!(painted.iter().any(|text| text.text() == "@Helper"));
                    assert!(painted.iter().any(|text| text.text().contains("@Offline")));
                    if !has_icon {
                        assert!(painted.iter().any(|text| text.text() == "H"));
                        let title = window.find("header-title-text").bounds();
                        let pill = window.find("header-title-pill").bounds();
                        assert!((f32::from(title.center().x - pill.center().x)).abs() <= 1.0);
                    }

                    window.press("enter", cx);
                    window.render_frame(cx);
                    assert!(window.try_find("mention-picker").is_none());
                    assert_eq!(
                        view.read(cx).bound_mention_prompt(cx).trim(),
                        "@Helper{bot}"
                    );
                    let composer_id = SharedString::from(format!("composer-mention-favicon-{key}"));
                    if has_icon {
                        let icon = window.find(composer_id).bounds();
                        assert_eq!(icon.size, gpui_kit::size(px(14.0), px(14.0)));
                        let label = gpui_kit::base::test_support::texts(window)
                            .into_iter()
                            .filter(|text| text.text() == "@Helper")
                            .max_by(|a, b| {
                                a.bounds()
                                    .origin
                                    .y
                                    .partial_cmp(&b.bounds().origin.y)
                                    .unwrap()
                            })
                            .unwrap();
                        assert!(
                            (f32::from(icon.center().y - label.bounds().center().y)).abs() <= 1.0
                        );
                    } else {
                        assert!(window.try_find(composer_id).is_none());
                    }
                }
            }
        }

        view.update(cx, |v, cx| v.clear_session_favicon(&key, cx));
        window.render_frame(cx);
        assert!(
            window
                .find(SharedString::from(format!("header-favicon-{key}")))
                .visible()
        );
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(source);
            v.selection.selected_session_host = Some("host-a".into());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window
                .try_find(SharedString::from(format!("header-favicon-{key}")))
                .is_none()
        );
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Source")
        );
    })
    .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
