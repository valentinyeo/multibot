use super::*;

#[test]
fn chat_find_computes_matches_and_wraps_next_prev() {
    let msgs = vec![
        ChatMessage {
            id: "1".into(),
            text: "Hello Alpha".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "2".into(),
            text: "Beta".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "3".into(),
            text: "alpha again".into(),
            ..Default::default()
        },
    ];
    let mut st = ChatViewState::default();
    st.open_find(&msgs, true);
    st.update_find_query("ALPHA", &msgs, true);
    assert_eq!(st.find_matches, vec![0, 2]);
    assert_eq!(st.active_find_message_index(), Some(0));
    assert_eq!(st.find_next(), Some(2));
    assert_eq!(st.find_next(), Some(0));
    assert_eq!(st.find_prev(), Some(2));
    st.close_find();
    assert!(!st.find_open);
    assert!(st.find_matches.is_empty());
}

#[gpui_kit::test]
fn chat_info_palette_title_copy_and_escape(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "info-session".into(),
                title: "Daily work".into(),
                cwd: Some("/srv/multibot".into()),
                model: Some("gpt-5.3-codex".into()),
                agent: AgentKind::Codex,
                effort: Some(EffortLevel::High),
                context_tokens: Some(42_000),
                context_limit: Some(200_000),
                ..Default::default()
            });
            v.connection.connected_host = Some("work-vps".into());
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Chat info", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::ChatInfo);
        assert!(window.find("chat-info-panel").visible());
        let row_text = |id: &str| {
            gpui_kit::base::test_support::texts(window)
                .into_iter()
                .filter(|text| {
                    text.path()
                        .contains(&gpui_kit::ElementId::from(SharedString::from(
                            id.to_string(),
                        )))
                })
                .map(|text| text.text().to_string())
                .collect::<String>()
        };
        for (id, expected) in [
            ("chat-info-title", "Daily work"),
            ("chat-info-id", "info-session"),
            ("chat-info-cwd", "/srv/multibot"),
            ("chat-info-runtime", "Codex · work-vps"),
            ("chat-info-model", "gpt-5.3-codex"),
            ("chat-info-effort", "High"),
            ("chat-info-context", "42k / 200k (21%)"),
        ] {
            assert_eq!(row_text(id), expected);
        }
        window.click("copy-chat-cwd", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("/srv/multibot")
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-info-panel").is_none());
        window.click("header-title-pill", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::ChatInfo);
        assert!(window.find("chat-info-panel").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-info-panel").is_none());

        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().agent = AgentKind::Shell;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("shell-title", cx);
        window.render_frame(cx);
        assert!(window.find("chat-info-panel").visible());
        window.click("close-chat-info", cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-info-panel").is_none());
        window.click("shell-title", cx);
        window.render_frame(cx);
        window.click_at("chat-info-backdrop", gpui_kit::point(px(2.0), px(2.0)), cx);
        window.render_frame(cx);
        assert!(window.try_find("chat-info-panel").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_capture_action_propagation_enter_routing_and_modal_precedence(cx: &mut TestAppContext) {
    use gpui_kit::component::input::InputEvent;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (handle, view) = open_test_chat_window(cx);
    let press_enter_count = Arc::new(AtomicUsize::new(0));
    let (daemon_tx, mut daemon_rx) = tokio::sync::mpsc::unbounded_channel();

    let _sub = cx
        .update_window(handle, |_, window, cx| {
            let prompt = view.read(cx).inputs.prompt_input.clone();
            let counter = press_enter_count.clone();
            let sub = cx.subscribe(&prompt, move |_input, ev: &InputEvent, _cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            });

            view.update(cx, |v, cx| {
                v.selection.selected_session = Some(SessionSummary {
                    id: "sess-r4".into(),
                    agent: AgentKind::Claude,
                    title: "R4 Regression".into(),
                    ..Default::default()
                });
                v.connection.daemon_tx = Some(daemon_tx);
                v.history.messages.clear();
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            window.render_frame(cx);

            // 1. Slash picker navigation: Down steps by 1 (0 -> 1, NEVER 2),
            //    PageDown steps by 1 page (1 -> 9, NEVER 16), Up steps by 1 (9 -> 8),
            //    PageUp steps by 1 page (8 -> 0).
            window.press("/", cx);
            window.render_frame(cx);
            assert!(view.read(cx).slash_picker_state.is_open());
            assert!(view.read(cx).slash_picker_state.filtered.len() > 16);
            assert_eq!(view.read(cx).slash_picker_state.selected, 0);

            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).slash_picker_state.selected,
                1,
                "Down must step slash picker by exactly 1 row (never double-step)"
            );

            window.press("pagedown", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).slash_picker_state.selected,
                9,
                "PageDown must step slash picker by exactly 1 page (8 rows, never 16)"
            );

            window.press("up", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).slash_picker_state.selected, 8);

            window.press("pageup", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).slash_picker_state.selected, 0);

            // 2. Slash picker Enter & Tab: replace span to "/plan ", emit ZERO PressEnter,
            //    and do NOT send a message.
            window.press("p", cx);
            window.press("l", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).slash_picker_state.is_open());
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "/plan "
            );
            assert_eq!(
                press_enter_count.load(Ordering::SeqCst),
                0,
                "Slash picker Enter must stop propagation and emit 0 InputEvent::PressEnter"
            );
            assert!(view.read(cx).history.messages.is_empty());
            assert!(daemon_rx.try_recv().is_err());

            // Tab also replaces cleanly with 0 PressEnter
            view.update(cx, |v, cx| {
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
            });
            window.render_frame(cx);
            window.press("/", cx);
            window.press("p", cx);
            window.press("l", cx);
            window.render_frame(cx);
            window.press("tab", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "/plan "
            );
            assert_eq!(press_enter_count.load(Ordering::SeqCst), 0);

            // 3. Chat Find (Ctrl+F) Backspace & Enter:
            //    Backspace edits find_query while preserving composer "my draft" 100%,
            //    Enter / Shift+Enter advance find_current with 0 PressEnter and 0 sends.
            view.update(cx, |v, cx| {
                v.history.messages = vec![
                    ChatMessage {
                        id: "f0".into(),
                        role: MessageRole::Assistant,
                        text: "first needle match".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "f1".into(),
                        role: MessageRole::Assistant,
                        text: "second needle match".into(),
                        ..Default::default()
                    },
                ];
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("my draft", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            window.render_frame(cx);

            window.press("ctrl-f", cx);
            window.press("n", cx);
            window.press("e", cx);
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.find_open);
            assert_eq!(view.read(cx).chat_state.find_query, "ne");
            assert_eq!(view.read(cx).chat_state.find_matches.len(), 2);

            window.press("backspace", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).chat_state.find_query, "n");
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "my draft",
                "Chat Find Backspace must stop propagation and never delete composer draft"
            );

            assert_eq!(view.read(cx).chat_state.find_current, 0);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).chat_state.find_current, 1);
            assert_eq!(
                press_enter_count.load(Ordering::SeqCst),
                0,
                "Chat Find Enter must stop propagation and emit 0 PressEnter"
            );
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "my draft",
                "Chat Find Enter must never send unsent composer draft"
            );
            assert!(daemon_rx.try_recv().is_err());

            window.press("shift-enter", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).chat_state.find_current, 0);
            assert_eq!(press_enter_count.load(Ordering::SeqCst), 0);

            // Escape closes Find
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).chat_state.find_open);

            // 4. Empty-composer nav Enter replies directly with 0 PressEnter
            view.update(cx, |v, cx| {
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
            });
            window.render_frame(cx);
            window.press("up", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(!view.read(cx).chat_state.message_action_menu_open);
            assert!(view.read(cx).chat_state.reply_quote.is_some());
            assert_eq!(
                press_enter_count.load(Ordering::SeqCst),
                0,
                "Empty-composer nav Enter must stop propagation and emit 0 PressEnter"
            );
            window.press("escape", cx);
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).chat_state.focused_message_idx, None);

            // 5. Enter with slash picker closed sends prompt cleanly ONCE
            view.update(cx, |v, cx| {
                v.history.messages.clear();
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("hello world", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                ""
            );
            assert_eq!(view.read(cx).history.messages.len(), 1);
            assert_eq!(view.read(cx).history.messages[0].text, "hello world");
            match daemon_rx.try_recv() {
                Ok(ClientRequest::SendPrompt { text, .. }) => {
                    assert_eq!(text, "hello world");
                }
                other => panic!("expected ClientRequest::SendPrompt, got {other:?}"),
            }
            assert!(daemon_rx.try_recv().is_err());
            assert_eq!(press_enter_count.load(Ordering::SeqCst), 0);

            // 6. Modal precedence: when slash_picker_state.is_open() AND table_modal_state.is_open()
            //    with prompt_input still focused, Tab/Enter/Up/Down/Backspace do NOT mutate
            //    hidden slash picker or composer, and Escape closes table_modal_state first!
            window.press("/", cx);
            window.press("p", cx);
            window.press("l", cx);
            window.render_frame(cx);
            assert!(view.read(cx).slash_picker_state.is_open());
            let sel_before = view.read(cx).slash_picker_state.selected;
            let table = crate::table_modal::parse_table("| A | B |\n|---|---|\n| 1 | 2 |")
                .expect("valid table");
            view.update(cx, |v, cx| {
                v.open_table_modal(table, "Modal Precedence Test", cx);
            });
            window.render_frame(cx);
            assert!(view.read(cx).table_modal_state.is_open());

            for key in ["tab", "enter", "up", "down", "pagedown", "backspace"] {
                window.press(key, cx);
                window.render_frame(cx);
                assert!(
                    view.read(cx).table_modal_state.is_open(),
                    "key {key} must not close table modal"
                );
                assert!(
                    view.read(cx).slash_picker_state.is_open(),
                    "key {key} must not accept/close hidden slash picker behind table modal"
                );
                assert_eq!(
                    view.read(cx).slash_picker_state.selected,
                    sel_before,
                    "key {key} must not mutate hidden slash picker selection behind table modal"
                );
                assert_eq!(
                    view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                    "/pl",
                    "key {key} must not mutate composer behind table modal"
                );
            }
            assert_eq!(press_enter_count.load(Ordering::SeqCst), 0);

            // Escape closes table_modal_state first while preserving slash_picker & composer
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                !view.read(cx).table_modal_state.is_open(),
                "Escape must close table_modal_state first"
            );
            assert!(
                view.read(cx).slash_picker_state.is_open(),
                "Closing table modal via Escape must preserve underlying slash picker"
            );
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "/pl"
            );

            // Shortcuts modal also blocks Find Backspace/Enter behind the modal
            window.press("escape", cx);
            window.press("ctrl-f", cx);
            window.press("x", cx);
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.find_open);
            assert_eq!(view.read(cx).chat_state.find_query, "x");
            view.update(cx, |v, cx| {
                v.active_modal = ActiveModal::Shortcuts;
                cx.notify();
            });
            window.render_frame(cx);
            window.press("backspace", cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).chat_state.find_query,
                "x",
                "ActiveModal::Shortcuts must prevent Find Backspace behind modal"
            );
            assert_eq!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "/pl",
                "ActiveModal::Shortcuts must prevent composer mutation behind modal"
            );

            sub
        })
        .unwrap();
}

#[gpui_kit::test]
fn focused_composer_capture_actions_nav_paste_end_and_normal_editing(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let sess = SessionSummary {
        id: "composer-nav-1".into(),
        agent: AgentKind::Claude,
        title: "Composer Nav".into(),
        ..Default::default()
    };

    let tmp_dir = std::env::temp_dir().join(format!("multibot-paste-cap-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let png_path = tmp_dir.join("pasted.png");
    std::fs::write(&png_path, b"\x89PNG\r\n\x1a\n12345678").unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::Assistant,
                    text: "First message".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::User,
                    text: "Waiting message".into(),
                    ..Default::default()
                },
            ];
            v.chat_state.failed_sends.insert(
                "m1".into(),
                FailedSend {
                    message_id: "m1".into(),
                    text: "Waiting message".into(),
                    reason: "offline".into(),
                },
            );
            v.inputs.prompt_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
                inp.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Up/Down/Delete directly while prompt-input is focused (NO ctrl-f!)
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.focused_message_idx,
            Some(1),
            "Up while empty prompt-input is focused must focus newest message"
        );

        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(0));

        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));

        window.press("delete", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).history.messages.len(),
            1,
            "Delete on focused waiting message while prompt-input is focused must cancel it"
        );

        // 2. End on empty focused prompt-input jumps to newest (clears focus)
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(0));
        window.press("end", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.focused_message_idx,
            None,
            "End on empty focused prompt-input must jump to newest"
        );

        // 3. Ctrl+V with ExternalPaths stages image while prompt-input is focused
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                [png_path.clone()].into_iter().collect(),
            ))],
        });
        window.press("ctrl-v", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.pending_attachments.len(),
            1,
            "Ctrl+V with ExternalPaths while prompt-input is focused must stage the image"
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .contains("pasted.png")
        );

        // 4. Normal text paste & non-empty Up stay untouched
        cx.write_to_clipboard(ClipboardItem::new_string(" hello".into()));
        window.press("ctrl-v", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .contains("hello"),
            "Ctrl+V with text clipboard must paste text normally"
        );
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.focused_message_idx,
            None,
            "Up with non-empty prompt-input must NOT hijack message navigation"
        );
    })
    .unwrap();

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui_kit::test]
fn shared_message_actions_fall_back_to_latest_visible_message(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![
                ChatMessage {
                    id: "older".into(),
                    role: MessageRole::User,
                    text: "Earlier message".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "latest".into(),
                    role: MessageRole::Assistant,
                    text: "Latest message".into(),
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.execute_focused_message_action(MessageMenuAction::Copy, window, cx)
        });
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            "Latest message"
        );
        view.update(cx, |v, cx| {
            v.execute_focused_message_action(MessageMenuAction::Reply, window, cx)
        });
        assert_eq!(
            view.read(cx)
                .chat_state
                .reply_quote
                .as_ref()
                .unwrap()
                .message_id,
            "latest"
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}
