use super::*;
use multibot_core::SidebarMode;
use multibot_proto::ServerEvent;

fn seed_draft_sessions(v: &mut MultibotView, agent: AgentKind) {
    v.connection.sessions = vec![
        SessionSummary {
            id: "draft-a".into(),
            agent,
            title: "First".into(),
            cwd: Some("/projects/a".into()),
            updated_at_ms: 10,
            ..Default::default()
        },
        SessionSummary {
            id: "draft-b".into(),
            agent: AgentKind::Claude,
            title: "Second".into(),
            cwd: Some("/projects/b".into()),
            updated_at_ms: 20,
            ..Default::default()
        },
    ];
    v.selection.selected_session = Some(v.connection.sessions[0].clone());
}

/// Next request other than the slash-command, project-dir refresh, or unwatch a draft sends on open or harness switch.
fn next_non_command_request(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientRequest>,
) -> Option<ClientRequest> {
    std::iter::from_fn(|| rx.try_recv().ok()).find(|request| {
        !matches!(
            request,
            ClientRequest::ListCommands { .. }
                | ClientRequest::UnwatchSession { .. }
                | ClientRequest::ListProjectDirs
        )
    })
}

fn assert_no_spawn(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientRequest>) {
    while let Ok(request) = rx.try_recv() {
        assert!(!matches!(request, ClientRequest::SpawnSession { .. }));
    }
}

fn assert_draft_subtitle(window: &Window, expected: &str) {
    assert!(window.find("sidebar-draft-subtitle").visible());
    assert!(
        gpui_kit::base::test_support::texts(window)
            .iter()
            .any(|text| {
                text.path().contains(&"sidebar-draft-subtitle".into()) && text.text() == expected
            }),
        "expected draft subtitle {expected}"
    );
}

#[gpui_kit::test]
fn draft_session_opens_locally_with_focus_and_inherited_defaults(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        {
            let v = view.read(cx);
            assert_eq!(v.active_modal, ActiveModal::Palette);
            assert_eq!(
                v.palette_state.mode,
                crate::palette::PaletteMode::DraftProjectPicker {
                    scope: crate::palette::DraftLauncherScope::All,
                }
            );
            assert!(
                v.inputs
                    .palette_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        }
        window.press("escape", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::None);
        let draft = v.chat_state.draft_session.as_ref().unwrap();
        assert_eq!(draft.agent, AgentKind::Antigravity);
        assert_eq!(draft.cwd.as_deref(), Some("/projects/a"));
        assert!(v.selection.selected_session.is_none());
        assert!(
            v.inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert!(window.find("sidebar-draft-row").visible());
        assert!(
            window.find("sidebar-draft-row").bounds().bottom()
                <= window.find("session-0").bounds().top()
        );
        assert!(
            window.find("sidebar-draft-row").bounds().size.height
                > window.find("session-0").bounds().size.height
        );
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| {
                    text.path().contains(&"sidebar-draft-row".into()) && text.text() == "New chat"
                })
        );
        assert_draft_subtitle(window, "agy · a");
        window.click("sidebar-draft-row", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.draft_session.is_some());
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert!(window.find("draft-harness-pill").visible());
        assert!(window.find("draft-project-pill").visible());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "New chat")
        );
        assert!(next_non_command_request(&mut rx).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_escape_closes_picker_then_restores_unsent_prompt(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Codex);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Unsent original", window, cx)
            });
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("draft-harness-pill", cx);
        window.render_frame(cx);
        assert!(window.find("draft-harness-menu").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .open_picker
                .is_none()
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.press("escape", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert!(v.chat_state.draft_session.is_none());
        assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "draft-a");
        assert_eq!(
            v.inputs.prompt_input.read(cx).value().as_str(),
            "Unsent original"
        );
        assert!(window.try_find("sidebar-draft-row").is_none());
        assert_no_spawn(&mut rx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_pickers_and_options_are_sent_atomically(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("draft-harness-pill", cx);
        window.render_frame(cx);
        window.click("draft-harness-option-1", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Codex
        );
        assert_draft_subtitle(window, "cdx · a");
        assert!(next_non_command_request(&mut rx).is_none());
        window.click("attach-file-btn", cx);
        window.render_frame(cx);
        window.click("composer-model-1", cx);
        window.render_frame(cx);
        window.click("composer-effort-2", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.input("no project", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.draft_session.as_ref().unwrap().cwd,
            None
        );
        assert_draft_subtitle(window, "cdx · No project");
        assert_no_spawn(&mut rx);
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.input("/projects/b", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .cwd
                .as_deref(),
            Some("/projects/b")
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert_no_spawn(&mut rx);
        assert_draft_subtitle(window, "cdx · b");
        window.input("Build it", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        match next_non_command_request(&mut rx).unwrap() {
            ClientRequest::SpawnSession {
                agent,
                cwd,
                initial_prompt,
                options,
                ..
            } => {
                assert_eq!(agent, AgentKind::Codex);
                assert_eq!(cwd, "/projects/b");
                assert_eq!(initial_prompt.as_deref(), Some("Build it"));
                let options = options.unwrap();
                assert_eq!(options.model.as_deref(), Some("gpt-5.4"));
                assert_eq!(options.effort, Some(EffortLevel::High));
            }
            request => panic!("unexpected request: {request:?}"),
        }
        assert!(view.read(cx).chat_state.draft_session.is_none());
        assert!(window.try_find("sidebar-draft-row").is_none());
        assert!(next_non_command_request(&mut rx).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_switching_real_session_discards_without_spawn(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Codex);
        });
        window.render_frame(cx);
        window.press("alt-t", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Codex
        );
        assert!(window.find("sidebar-draft-row").visible());
        window.click("session-0", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.draft_session.is_none());
        assert!(view.read(cx).selection.selected_session.is_some());
        assert!(window.try_find("sidebar-draft-row").is_none());
        assert_no_spawn(&mut rx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_failed_spawn_preserves_input_and_shell_can_submit_empty(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.input("Keep this", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.draft_session.is_some());
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_str(), "Keep this");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("", window, cx));
        });
        window.click("draft-harness-pill", cx);
        window.render_frame(cx);
        window.click("draft-harness-option-3", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(next_non_command_request(&mut rx), Some(ClientRequest::SpawnSession { agent: AgentKind::Shell, initial_prompt: None, cwd, .. }) if cwd == "."));
        assert!(view.read(cx).chat_state.draft_session.is_none());
    }).unwrap();
}

#[gpui_kit::test]
fn draft_session_no_project_resolves_shared_parent_and_inbox_discards(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Shell);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Antigravity
        );
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.input("no project", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(
            v.resolve_draft_cwd(v.chat_state.draft_session.as_ref().unwrap()),
            "/projects"
        );
        window.press("alt-i", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.draft_session.is_none());
        assert_no_spawn(&mut rx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_all_supported_harness_options_and_resets(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        for (index, agent, model) in [
            (0, AgentKind::Antigravity, "gemini-4-carbon"),
            (1, AgentKind::Codex, "gpt-5.4"),
            (2, AgentKind::Claude, "sonnet"),
        ] {
            window.click("draft-harness-pill", cx);
            window.render_frame(cx);
            window.click(format!("draft-harness-option-{index}"), cx);
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.draft_options.is_default());
            window.click("attach-file-btn", cx);
            window.render_frame(cx);
            window.click("composer-model-1", cx);
            window.render_frame(cx);
            window.click("composer-permission-2", cx);
            window.render_frame(cx);
            let options = view.read(cx).spawn_composer_options(agent).unwrap();
            assert_eq!(options.model.as_deref(), Some(model));
            assert_eq!(options.permission, Some(PermissionLevel::Auto));
            if agent != AgentKind::Claude {
                assert!(
                    view.read(cx)
                        .spawn_composer_options(AgentKind::Claude)
                        .is_none()
                );
            }
            window.press("escape", cx);
            window.render_frame(cx);
        }
        assert!(next_non_command_request(&mut rx).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_empty_ai_is_local_and_attachment_only_spawns_once(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(next_non_command_request(&mut rx).is_none());
        assert!(view.read(cx).chat_state.draft_session.is_some());
        view.update(cx, |v, _| {
            v.chat_state.pending_attachments.push(StagedAttachment {
                path: PathBuf::from("/tmp/draft-image.png"),
                is_image: true,
                size_bytes: 12,
                inserted_token: "draft-image.png".into(),
            });
        });
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(next_non_command_request(&mut rx), Some(ClientRequest::SpawnSession {
            agent: AgentKind::Antigravity, initial_prompt: Some(prompt), ..
        }) if prompt == "/tmp/draft-image.png"));
        assert!(view.read(cx).chat_state.pending_attachments.is_empty());
        window.press("enter", cx);
        assert!(next_non_command_request(&mut rx).is_none());
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .draft_session
                .as_ref()
                .unwrap()
                .agent,
            AgentKind::Antigravity
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_sidebar_returns_to_top_in_both_modes(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Codex);
            for index in 0..60 {
                v.connection.sessions.push(SessionSummary {
                    id: format!("scroll-{index}"),
                    title: format!("Chat {index}"),
                    ..v.connection.sessions[0].clone()
                });
            }
        });
        for mode in [SidebarMode::Open, SidebarMode::Collapsed] {
            view.update(cx, |v, cx| v.set_sidebar_mode_synced(mode, cx));
            window.render_frame(cx);
            view.update(cx, |v, _| {
                let scroll = if mode == SidebarMode::Open {
                    &v.sidebar_state.scroll_handle
                } else {
                    &v.sidebar_state.rail_scroll_handle
                };
                scroll.set_offset(gpui_kit::point(px(0.0), px(-800.0)));
            });
            window.render_frame(cx);
            let scroll = if mode == SidebarMode::Open {
                view.read(cx).sidebar_state.scroll_handle.clone()
            } else {
                view.read(cx).sidebar_state.rail_scroll_handle.clone()
            };
            assert!(scroll.offset().y < px(0.0));
            window.press("ctrl-t", cx);
            window.render_frame(cx);
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(scroll.offset().y, px(0.0));
            let (draft_id, real_id) = if mode == SidebarMode::Open {
                ("sidebar-draft-row", "session-0")
            } else {
                ("sidebar-rail-draft", "rail-session-0")
            };
            assert!(window.find(draft_id).visible());
            let draft_bounds = window.find(draft_id).bounds();
            let real_bounds = window.find(real_id).bounds();
            assert_eq!(draft_bounds.size.width, real_bounds.size.width);
            if mode == SidebarMode::Open {
                assert!(draft_bounds.size.height > real_bounds.size.height);
            } else {
                assert_eq!(draft_bounds.size, real_bounds.size);
            }
            if mode == SidebarMode::Collapsed {
                assert_eq!(draft_bounds.size, gpui_kit::size(px(36.0), px(36.0)));
                assert!(
                    gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|text| {
                            text.path().contains(&draft_id.into()) && text.text() == "NC"
                        })
                );
                let bounds = draft_bounds.scale(window.scale_factor());
                assert!(window.painted_quads().iter().any(|quad| {
                    quad.bounds == bounds
                        && quad.background == gpui_kit::Background::from(theme::bg_active_row())
                }));
                assert!(window.painted_quads().iter().any(|quad| {
                    quad.bounds == bounds && quad.border_color == theme::text_secondary()
                }));
            } else {
                let subtitle = window.find("sidebar-draft-subtitle").bounds();
                assert_eq!(subtitle.left() - draft_bounds.left(), px(12.0));
            }
            assert!(draft_bounds.bottom() <= window.find(real_id).bounds().top());
            window.click(draft_id, cx);
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.draft_session.is_some());
            assert!(
                view.read(cx)
                    .inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert!(next_non_command_request(&mut rx).is_none());
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find(draft_id).is_none());
            assert_no_spawn(&mut rx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_background_events_never_hijack_draft(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| seed_draft_sessions(v, AgentKind::Codex));
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            let session = v.connection.sessions[0].clone();
            let host = v.current_host_label().to_string();
            for event in [
                ServerEvent::Sessions {
                    sessions: v.connection.sessions.clone(),
                },
                serde_json::from_value(serde_json::json!({
                    "event": "history", "session_id": session.id,
                    "messages": [{"id":"other", "role":"user", "text":"Unrelated"}]
                }))
                .unwrap(),
                serde_json::from_value(serde_json::json!({
                    "event": "history_append", "session_id": session.id,
                    "messages": [{"id":"other", "role":"user", "text":"Unrelated"}]
                }))
                .unwrap(),
                ServerEvent::SessionSpawned {
                    session: session.clone(),
                },
            ] {
                v.handle_daemon_server_event_with_hint(&host, event, false, cx);
                assert!(v.chat_state.draft_session.is_some());
                assert!(v.selection.selected_session.is_none());
                assert!(v.history.messages.is_empty());
                assert!(
                    v.inputs
                        .prompt_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            }
            // The draft's own submitted spawn must still open normally.
            v.selection.pending_spawn_open = true;
            v.selection.pending_spawn_host = Some(host.clone());
            v.handle_daemon_server_event_with_hint(
                &host,
                ServerEvent::SessionSpawned { session },
                false,
                cx,
            );
            assert!(v.chat_state.draft_session.is_none());
            assert!(v.selection.selected_session.is_some());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_project_palette_searches_all_hosts_and_routes_spawn(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel();
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.connected_host = Some("vps-a".into());
            v.connection.host_txs.insert("vps-a".into(), tx_a);
            v.connection.host_txs.insert("vps-b".into(), tx_b);
            // Include session-only folders without hiding never-used repos.
            v.connection.host_sessions = vec![("vps-b".into(), SessionSummary {
                cwd: Some("/repos/session-only".into()), ..Default::default()
            })];
            for (host, directories) in [
                ("vps-a", vec!["/repos/unused-a".into()]),
                ("vps-b", vec!["/repos/unused-b".into(), "/repos/unused-b".into()]),
            ] {
                v.handle_daemon_server_event_with_hint(host, ServerEvent::ProjectDirs { directories, git_remotes: std::collections::BTreeMap::new(), github_repos: Vec::new() }, false, cx);
            }
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        assert!(window.try_find("draft-project-menu").is_none());
        assert!(
            std::iter::from_fn(|| rx_a.try_recv().ok())
                .any(|req| matches!(req, ClientRequest::ListProjectDirs))
        );
        assert!(
            std::iter::from_fn(|| rx_b.try_recv().ok())
                .any(|req| matches!(req, ClientRequest::ListProjectDirs))
        );
        let command_count = |query: &str| {
            view.read(cx)
                .build_palette_rows(query, now_unix_ms())
                .into_iter()
                .filter(|row| matches!(row, multibot_core::workspaces::PaletteRow::Command { .. }))
                .count()
        };
        assert_eq!(command_count(""), 5);
        // Leading host token narrows to vps-b's folders (`No project`, `session-only`, `unused-b`).
        assert_eq!(command_count("vps-b"), 3);
        // Valid folder names also offer "Create folder" on servers that lack that folder.
        assert_eq!(command_count("unused-b"), 2);
        window.input("unused-b", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        let draft = v.chat_state.draft_session.as_ref().unwrap();
        assert_eq!(draft.host, "vps-b");
        assert_eq!(draft.cwd.as_deref(), Some("/repos/unused-b"));
        assert_eq!(v.active_modal, ActiveModal::None);
        assert!(v.inputs.prompt_input.read(cx).focus_handle(cx).is_focused(window));
        assert!(matches!(rx_b.try_recv(), Ok(ClientRequest::ListCommands { cwd: Some(cwd), .. }) if cwd == "/repos/unused-b"));
        window.input("Build it", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(rx_b.try_recv(), Ok(ClientRequest::SpawnSession { cwd, initial_prompt: Some(prompt), .. }) if cwd == "/repos/unused-b" && prompt == "Build it"));
        assert_no_spawn(&mut rx_a);
    }).unwrap();
}

#[gpui_kit::test]
fn draft_session_project_palette_escape_preserves_draft_and_focus(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| v.connection.daemon_tx = Some(tx));
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.input("Keep this draft", cx);
        window.click("draft-project-pill", cx);
        window.render_frame(cx);
        window.input("not found", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::None);
        assert!(v.chat_state.draft_session.is_some());
        assert!(v.selection.selected_session.is_none());
        assert_eq!(
            v.inputs.prompt_input.read(cx).value().as_str(),
            "Keep this draft"
        );
        assert!(
            v.inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}

fn valentin_mode_command() -> multibot_proto::SlashCommandItem {
    multibot_proto::SlashCommandItem {
        name: "valentin-mode".into(),
        description: "Work in Valentin's style".into(),
        trigger: "/".into(),
        source: "user_skill".into(),
        opens_in_terminal: false,
    }
}

fn deliver_commands(
    view: &gpui_kit::Entity<MultibotView>,
    agent: AgentKind,
    cx: &mut gpui_kit::App,
) {
    view.update(cx, |v, cx| {
        let host = v.active_session_host().to_string();
        v.handle_daemon_server_event_with_hint(
            &host,
            ServerEvent::Commands {
                agent,
                cwd: None,
                items: vec![valentin_mode_command()],
            },
            false,
            cx,
        );
    });
}

/// The picker header badge renders `slash_picker_state.agent`.
fn assert_slash_badge(
    window: &Window,
    view: &gpui_kit::Entity<MultibotView>,
    cx: &gpui_kit::App,
    agent: AgentKind,
) {
    assert!(window.find("slash-picker").visible());
    assert_eq!(view.read(cx).slash_picker_state.agent, agent);
}

fn picker_names(view: &gpui_kit::Entity<MultibotView>, cx: &gpui_kit::App) -> Vec<String> {
    view.read(cx)
        .slash_picker_state
        .filtered
        .iter()
        .map(|item| item.name.clone())
        .collect()
}

#[gpui_kit::test]
fn draft_session_loads_draft_harness_skills_for_first_slash_command(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ListCommands { agent: AgentKind::Antigravity, cwd: Some(cwd) })
                if cwd == "/projects/a"
        ));
        // Drain the launcher's ListProjectDirs request.
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ListProjectDirs)));
        // The skills arrive while the user is already typing the command.
        for key in ["/", "v", "a", "l"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert_eq!(view.read(cx).slash_picker_state.agent, AgentKind::Antigravity);
        assert!(!picker_names(&view, cx).contains(&"valentin-mode".to_string()));
        deliver_commands(&view, AgentKind::Antigravity, cx);
        window.render_frame(cx);
        assert_eq!(picker_names(&view, cx).first().map(String::as_str), Some("valentin-mode"));
        assert_slash_badge(window, &view, cx, AgentKind::Antigravity);
        assert!(window.find("slash-item-0").visible());
        window.press("tab", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/valentin-mode "
        );
        assert!(!view.read(cx).slash_picker_state.is_open());
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(
            next_non_command_request(&mut rx),
            Some(ClientRequest::SpawnSession {
                agent: AgentKind::Antigravity,
                initial_prompt: Some(prompt),
                ..
            }) if prompt == "/valentin-mode"
        ));
        let v = view.read(cx);
        assert!(v.chat_state.draft_session.is_none());
        assert!(!v.slash_picker_state.is_open());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_slash_command_with_text_uses_cached_harness_skills(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        // The skills arrive before the user types.
        deliver_commands(&view, AgentKind::Antigravity, cx);
        for key in ["/", "v", "a", "l"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert_slash_badge(window, &view, cx, AgentKind::Antigravity);
        assert_eq!(picker_names(&view, cx).first().map(String::as_str), Some("valentin-mode"));
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/valentin-mode "
        );
        assert!(next_non_command_request(&mut rx).is_none());
        window.input("check this", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(
            next_non_command_request(&mut rx),
            Some(ClientRequest::SpawnSession {
                agent: AgentKind::Antigravity,
                initial_prompt: Some(prompt),
                ..
            }) if prompt == "/valentin-mode check this"
        ));
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_harness_switch_reloads_slash_commands(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ListCommands { agent: AgentKind::Antigravity, .. })
        ));
        assert!(matches!(rx.try_recv(), Ok(ClientRequest::ListProjectDirs)));
        window.click("draft-harness-pill", cx);
        window.render_frame(cx);
        window.click("draft-harness-option-1", cx);
        window.render_frame(cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ListCommands { agent: AgentKind::Codex, cwd: Some(cwd) })
                if cwd == "/projects/a"
        ));
        window.press("/", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).slash_picker_state.agent, AgentKind::Codex);
        assert_slash_badge(window, &view, cx, AgentKind::Codex);
        // Switching while the picker is open updates it live.
        view.update(cx, |v, cx| v.set_draft_agent(AgentKind::Claude, window, cx));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ListCommands { agent: AgentKind::Claude, .. })
        ));
        deliver_commands(&view, AgentKind::Claude, cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert_eq!(view.read(cx).slash_picker_state.agent, AgentKind::Claude);
        assert_slash_badge(window, &view, cx, AgentKind::Claude);
        assert!(picker_names(&view, cx).contains(&"valentin-mode".to_string()));
        // Re-picking the same harness sends nothing.
        view.update(cx, |v, cx| v.set_draft_agent(AgentKind::Claude, window, cx));
        assert!(rx.try_recv().is_err());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_command_browser_shows_draft_harness_commands(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        deliver_commands(&view, AgentKind::Antigravity, cx);
        while rx.try_recv().is_ok() {}
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientRequest::ListCommands { agent: AgentKind::Antigravity, .. })
        ));
        let state = &view.read(cx).slash_picker_state;
        assert!(state.is_open() && state.browse_mode);
        assert_eq!(state.agent, AgentKind::Antigravity);
        assert!(picker_names(&view, cx).contains(&"valentin-mode".to_string()));
        assert_slash_badge(window, &view, cx, AgentKind::Antigravity);
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_session_first_message_counts_its_slash_command(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.connection.daemon_tx = Some(tx);
            seed_draft_sessions(v, AgentKind::Antigravity);
        });
        window.render_frame(cx);
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        window.input("/plan the release", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(matches!(
            next_non_command_request(&mut rx),
            Some(ClientRequest::SpawnSession { .. })
        ));
        assert_eq!(
            view.read(cx).settings.slash_command_usage["plan"].count,
            1
        );
    })
    .unwrap();
}
