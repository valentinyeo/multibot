use super::*;

#[gpui_kit::test]
fn mid_sentence_slash_and_codex_dollar_triggers_open_slash_picker(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        // 1. Codex mid-sentence `$` trigger: "run $ve" + 'r' -> picker opens
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-codex".into(),
                agent: AgentKind::Codex,
                title: "Codex".into(),
                ..Default::default()
            });
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("run $ve", window, cx);
                input.set_selected_range(7..7, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("r", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).slash_picker_state.is_open(),
            "mid-sentence Codex $ trigger must open slash picker"
        );

        // 2. Claude mid-sentence `/` trigger: "please /p" + 'l' -> picker opens
        view.update(cx, |v, cx| {
            v.slash_picker_state.close();
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-claude".into(),
                agent: AgentKind::Claude,
                title: "Claude".into(),
                ..Default::default()
            });
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("please /p", window, cx);
                input.set_selected_range(9..9, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).slash_picker_state.is_open(),
            "mid-sentence Claude / trigger must open slash picker"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn session_mentions_picker_binds_duplicate_names_and_sends_exact_id(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let sender = SessionSummary {
                id: "sender".into(),
                title: "Sender".into(),
                ..Default::default()
            };
            v.connection.sessions = vec![
                sender.clone(),
                SessionSummary {
                    id: "dup-a".into(),
                    title: "Same Name".into(),
                    ..Default::default()
                },
                SessionSummary {
                    id: "dup-b".into(),
                    title: "Same Name".into(),
                    ..Default::default()
                },
            ];
            v.selection.selected_session = Some(sender);
            v.connection.daemon_tx = Some(tx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        window.press("@", cx);
        window.render_frame(cx);
        assert!(window.find("mention-picker").visible());
        assert_eq!(view.read(cx).mention_picker_state.filtered.len(), 3);
        window.press("s", cx);
        window.press("a", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).mention_picker_state.filtered.len(), 2);
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).mention_picker_state.is_open());
        assert!(view.read(cx).history.messages.is_empty());
        while let Ok(request) = rx.try_recv() {
            assert!(!matches!(request, ClientRequest::SendPrompt { .. }));
        }
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "@Same Name "
        );
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).tokens().len(), 1);
        assert_eq!(
            view.read(cx).bound_mention_prompt(cx).trim(),
            "@Same Name{dup-b}"
        );
        // Undo/redo must preserve the target, not guess from the duplicate display name.
        window.press("ctrl-z", cx);
        window.press("ctrl-y", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).bound_mention_prompt(cx).trim(),
            "@Same Name{dup-b}"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        // The active chat's own prompt goes out before its mentions, so the daemon clears
        // that chat's stale automated depth before the depth-1 mention hops arrive.
        let mut order = Vec::new();
        while let Ok(request) = rx.try_recv() {
            match request {
                ClientRequest::SendPrompt { text, .. } => {
                    assert_eq!(text, "@Same Name{dup-b}");
                    order.push("prompt");
                }
                ClientRequest::SendCrossSession {
                    target_session_id, ..
                } => {
                    assert_eq!(target_session_id, "dup-b");
                    order.push("mention");
                }
                _ => {}
            }
        }
        assert_eq!(order, vec!["prompt", "mention"]);
        window.press("@", cx);
        window.render_frame(cx);
        assert!(view.read(cx).mention_picker_state.is_open());
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        assert!(!view.read(cx).mention_picker_state.is_open());
        window.press("escape", cx);
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.browse_mode);
        assert!(!view.read(cx).mention_picker_state.is_open());
    })
    .unwrap();
}

#[gpui_kit::test]
fn session_mentions_escape_keeps_text_and_click_jumps_exact_host_session(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let source = SessionSummary {
            id: "source".into(),
            title: "Source".into(),
            ..Default::default()
        };
        let first = SessionSummary {
            id: "first".into(),
            title: "Same".into(),
            ..Default::default()
        };
        let second = SessionSummary {
            id: "second".into(),
            title: "Same".into(),
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            v.connection.host_sessions = vec![
                ("host-a".into(), source.clone()),
                ("host-a".into(), first.clone()),
                ("host-b".into(), second.clone()),
            ];
            v.selection.selected_session = Some(source.clone());
            v.selection.selected_session_host = Some("host-a".into());
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("@", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "@"
        );
        assert!(!view.read(cx).mention_picker_state.is_open());
        for role in [MessageRole::User, MessageRole::Assistant] {
            for with_blocks in [false, true] {
                view.update(cx, |v, cx| {
                    v.selection.selected_session = Some(source.clone());
                    v.selection.selected_session_host = Some("host-a".into());
                    let text = "@Same{second}";
                    v.history.messages = vec![ChatMessage {
                        id: "mention-link".into(),
                        role,
                        text: text.into(),
                        blocks: if with_blocks {
                            vec![MessageBlock::Text { text: text.into() }]
                        } else {
                            vec![]
                        },
                        ..Default::default()
                    }];
                    cx.notify();
                });
                window.render_frame(cx);
                window.click_at("msg-bubble-0", gpui_kit::point(px(24.0), px(20.0)), cx);
                assert_eq!(
                    view.read(cx)
                        .selection
                        .selected_session
                        .as_ref()
                        .unwrap()
                        .id,
                    "second",
                    "{role:?}, blocks={with_blocks}"
                );
                assert_eq!(view.read(cx).active_session_host(), "host-b");
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_slash_picker_zero_lag_sync_tab_enter_replace_and_browse_mode(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-slash-live".into(),
                agent: AgentKind::Claude,
                title: "Claude".into(),
                ..Default::default()
            });
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Typing "/" immediately opens picker on frame 0 (zero 1-keystroke lag)
        window.press("/", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/"
        );
        assert!(
            view.read(cx).slash_picker_state.is_open(),
            "typing '/' must open slash picker immediately"
        );
        assert_eq!(
            view.read(cx).slash_picker_state.trigger.as_ref().map(|t| (
                t.start_byte,
                t.end_byte,
                t.query.as_str()
            )),
            Some((0, 1, ""))
        );

        // 2. Typing "p", "l" immediately filters on "pl" with top item "plan" (NOT "permissions")
        window.press("p", cx);
        window.render_frame(cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pl"
        );
        assert_eq!(
            view.read(cx).slash_picker_state.trigger.as_ref().map(|t| (
                t.start_byte,
                t.end_byte,
                t.query.as_str()
            )),
            Some((0, 3, "pl"))
        );
        assert_eq!(
            view.read(cx)
                .slash_picker_state
                .filtered
                .first()
                .map(|i| i.name.as_str()),
            Some("plan")
        );

        // 3. Pressing Enter replaces "/pl" with "/plan " (NOT "/pl /plan "), closes picker, does NOT send
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/plan "
        );
        assert!(!view.read(cx).slash_picker_state.is_open());
        assert!(view.read(cx).history.messages.is_empty());

        // 4. Typing "/pl" then pressing Tab replaces "/pl" with "/plan "
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("/", cx);
        window.press("p", cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        window.press("tab", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/plan "
        );
        assert!(!view.read(cx).slash_picker_state.is_open());

        // 5. Pressing Escape closes picker and stays closed (KeyUp must NOT reopen it!)
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("/", cx);
        window.press("p", cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).slash_picker_state.is_open());
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pl"
        );

        // 6. Mid-sentence Claude "please /pl" + Enter -> "please /plan "
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.select_all(window, cx);
                input.replace("please ", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("/", cx);
        window.press("p", cx);
        window.press("l", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "please /plan "
        );

        // 7. Codex "run $ver" + Tab -> "run $verify-multibot "
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-codex-live".into(),
                agent: AgentKind::Codex,
                title: "Codex".into(),
                ..Default::default()
            });
            v.slash_picker_state.set_daemon_commands(
                AgentKind::Codex,
                vec![multibot_proto::SlashCommandItem {
                    name: "verify-multibot".into(),
                    description: "Run verify suite".into(),
                    trigger: "$".into(),
                    source: "skill".into(),
                    opens_in_terminal: false,
                }],
            );
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.select_all(window, cx);
                input.replace("run ", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("$", cx);
        window.press("v", cx);
        window.press("e", cx);
        window.press("r", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        window.press("tab", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "run $verify-multibot "
        );
        assert!(!view.read(cx).slash_picker_state.is_open());

        // 8. Ctrl+/ browse mode: "hello " -> Ctrl+/ -> "pl" -> Enter -> "hello /plan "
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-claude-browse".into(),
                agent: AgentKind::Claude,
                title: "Claude".into(),
                ..Default::default()
            });
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.select_all(window, cx);
                input.replace("hello ", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert_eq!(view.read(cx).slash_picker_state.browse_anchor_byte, Some(6));
        window.press("p", cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .slash_picker_state
                .filtered
                .first()
                .map(|i| i.name.as_str()),
            Some("plan")
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "hello /plan "
        );
        assert!(!view.read(cx).slash_picker_state.is_open());

        // 9. Ctrl+/ browse mode: "hello " -> Ctrl+/ -> Backspace past anchor immediately closes picker
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.select_all(window, cx);
                input.replace("hello ", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "hello"
        );
        assert!(
            !view.read(cx).slash_picker_state.is_open(),
            "backspacing past Ctrl+/ browse anchor must immediately close picker"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_modal_printable_guard_and_find_slash_routing_regressions(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-r5".into(),
                agent: AgentKind::Claude,
                title: "R5 Regression".into(),
                ..Default::default()
            });
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::Assistant,
                    text: "first needle line".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::Assistant,
                    text: "second needle line".into(),
                    ..Default::default()
                },
            ];
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        // 1. Printable characters behind table_modal_state and ActiveModal::Shortcuts
        //    must leave prompt_input 100% untouched.
        window.press("/", cx);
        window.press("p", cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pl"
        );
        assert!(view.read(cx).slash_picker_state.is_open());

        let table = crate::table_modal::parse_table("| Op | Desc |\n|---|---|\n| `|` | OR |")
            .expect("valid table");
        view.update(cx, |v, cx| {
            v.open_table_modal(table, "Printable Guard Test", cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).table_modal_state.is_open());

        window.press("a", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pl",
            "Typing 'a' behind open table modal must not mutate prompt_input"
        );

        // Escape still closes table modal cleanly
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).table_modal_state.is_open());

        // Shortcuts modal also blocks printable 'z' behind modal
        view.update(cx, |v, cx| {
            v.slash_picker_state.close();
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("draft", window, cx);
                input.focus(window, cx);
            });
            v.active_modal = ActiveModal::Shortcuts;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("z", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "draft",
            "Typing 'z' behind ActiveModal::Shortcuts must not mutate prompt_input"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);

        // 2. Shift+Enter and Alt+Enter while slash picker is open must NOT
        //    accept "/plan " and must keep slash_picker_state.is_open() == true.
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("/", cx);
        window.press("p", cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pl"
        );

        for chord in ["shift-enter", "alt-enter"] {
            window.press(chord, cx);
            window.render_frame(cx);
            assert!(
                view.read(cx).slash_picker_state.is_open(),
                "{chord} must keep slash_picker_state open"
            );
            assert_ne!(
                view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
                "/plan ",
                "{chord} must NOT accept '/plan ' from slash picker"
            );
        }

        // Reset composer cleanly to "/pl" with slash picker open
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("/", cx);
        window.press("p", cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pl"
        );

        // 3. Ctrl+F while slash picker is open closes slash_picker_state so Find Enter
        //    advances find_current and leaves composer "/pl" untouched; Ctrl+/ while Find
        //    is open closes Find.
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        assert!(
            !view.read(cx).slash_picker_state.is_open(),
            "Ctrl+F must close slash_picker_state"
        );

        window.press("n", cx);
        window.press("e", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.find_query, "ne");
        assert_eq!(view.read(cx).chat_state.find_matches.len(), 2);
        assert_eq!(view.read(cx).chat_state.find_current, 0);

        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_current,
            1,
            "Find Enter must advance find_current when opened over slash picker"
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pl",
            "Find Enter must leave composer '/pl' untouched"
        );

        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).chat_state.find_open,
            "Ctrl+/ must close Chat Find"
        );
        assert!(
            view.read(cx).slash_picker_state.is_open(),
            "Ctrl+/ must open slash command browser"
        );
        window.press("escape", cx);
        window.render_frame(cx);

        // 4. Ctrl+Backspace (DeleteToPreviousWordStart) and Home+Delete (Delete) while
        //    Chat Find is open must leave composer drafts 100% untouched.
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("hello world", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-f", cx);
        window.press("a", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);

        window.press("ctrl-backspace", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "hello world",
            "Ctrl+Backspace while Find is open must NOT delete words from composer draft"
        );

        window.press("escape", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("hello draft", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-f", cx);
        window.press("n", cx);
        window.render_frame(cx);

        window.press("home", cx);
        window.press("delete", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "hello draft",
            "Home+Delete while Find is open must NOT delete characters from composer draft"
        );

        // 5. Multi-word Chat Find search ("first needle") via Spacebar must append space
        //    to find_query, match message 0, and leave composer draft untouched (no ' ' leak).
        window.press("escape", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("my draft", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        window.press("ctrl-f", cx);
        for k in [
            "f", "i", "r", "s", "t", "space", "n", "e", "e", "d", "l", "e",
        ] {
            window.press(k, cx);
        }
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_query,
            "first needle",
            "Spacebar must append space into multi-word Chat Find query"
        );
        assert_eq!(
            view.read(cx).chat_state.find_matches,
            vec![0],
            "Multi-word Chat Find query 'first needle' must match message 0"
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "my draft",
            "Spacebar inside Chat Find must NOT leak ' ' into composer draft"
        );

        // 6. With empty composer + Find open, Up/Down/End must NOT fall through into
        //    empty-composer message navigation behind Find.
        window.press("escape", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.chat_state.focused_message_idx = None;
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);

        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        for nav_key in ["up", "down", "end"] {
            window.press(nav_key, cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).chat_state.focused_message_idx,
                None,
                "{nav_key} while Find is open must NOT fall through into empty-composer nav"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn chat_tokens_render_for_both_roles_and_keep_copy_and_mention_actions(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let source = SessionSummary { id: "source".into(), title: "Source".into(), ..Default::default() };
        let bot = SessionSummary { id: "bot".into(), title: "Helper".into(), agent: AgentKind::Codex, ..Default::default() };
        let mention_url = crate::mention_picker::mention_url(&canonical_session_key("host-b", bot.agent, &bot.id));
        let code = "let answer = 42; // /plan @Helper";
        let text = format!("https://example.com/foo/bar\n\nUse /poteto-mode with @Helper and `inline_code`.\n\n```rust\n{code}\n```");
        for role in [MessageRole::User, MessageRole::Assistant] {
            for with_blocks in [false, true] {
                view.update(cx, |v, cx| {
                    v.connection.host_sessions = vec![("host-a".into(), source.clone()), ("host-b".into(), bot.clone())];
                    v.selection.selected_session = Some(source.clone());
                    v.selection.selected_session_host = Some("host-a".into());
                    v.history.messages = vec![ChatMessage {
                        id: format!("tokens-{role:?}-{with_blocks}"), role, text: text.clone(),
                        blocks: if with_blocks { vec![MessageBlock::Text { text: text.clone() }] } else { vec![] },
                        ..Default::default()
                    }];
                    cx.notify();
                });
                window.render_frame(cx);
                let painted = gpui_kit::base::test_support::texts(window);
                for expected in ["https://example.com/foo/bar", "/poteto-mode", "@Helper", "inline_code", code, "rust"] {
                    assert!(painted.iter().any(|t| t.text().contains(expected)), "missing {expected}, {role:?}, blocks={with_blocks}");
                }
                assert!(!painted.iter().any(|t| t.text().contains("multibot-skill://")));
                let copy_id = format!("copy-code-0-{:016x}", fnv1a_64(code.as_bytes()));
                window.click(copy_id, cx);
                assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(code));
                assert_eq!(view.read(cx).notice.as_deref(), Some("Copied code block."));
                let bounds = window.find(SharedString::from(mention_url.clone())).bounds();
                window.drag(bounds.center(), bounds.center() + gpui_kit::point(px(32.0), px(0.0)), cx);
                assert_eq!(view.read(cx).selection.selected_session.as_ref().unwrap().id, "source");
                window.render_frame(cx);
                window.click(SharedString::from(mention_url.clone()), cx);
                assert_eq!(view.read(cx).selection.selected_session.as_ref().unwrap().id, "bot");
                assert_eq!(view.read(cx).active_session_host(), "host-b");
            }
        }
    }).unwrap();
}

#[gpui_kit::test]
fn slash_picker_syncs_input_changes_without_key_events(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    for (agent, prefix) in [(AgentKind::Claude, "/"), (AgentKind::Codex, "$")] {
        let item = multibot_proto::SlashCommandItem {
            name: "valentin-mode".into(),
            trigger: prefix.into(),
            description: String::new(),
            source: "skill".into(),
            opens_in_terminal: false,
        };
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.selection.selected_session = Some(SessionSummary {
                    id: "input-change".into(),
                    agent,
                    ..Default::default()
                });
                v.slash_picker_state
                    .set_daemon_commands(agent, vec![item.clone()]);
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.replace(format!("{prefix}val"), window, cx);
                });
            });
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                view.read(cx)
                    .slash_picker_state
                    .trigger
                    .as_ref()
                    .map(|t| t.end_byte),
                Some(4)
            );
            view.update(cx, |v, cx| {
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.replace("e", window, cx);
                });
            });
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let trigger = view.read(cx).slash_picker_state.trigger.as_ref().unwrap();
            assert_eq!((trigger.start_byte, trigger.end_byte), (0, 5));
            assert_eq!(trigger.query, "vale");
            view.update(cx, |v, cx| v.accept_slash_command(item, window, cx));
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let v = view.read(cx);
            let input = v.inputs.prompt_input.read(cx);
            assert_eq!(input.value().as_ref(), format!("{prefix}valentin-mode "));
            assert_eq!(input.tokens().len(), 1);
            assert_eq!(
                input.tokens()[0].token().id().as_ref(),
                "skill:valentin-mode"
            );
            assert!(!v.slash_picker_state.is_open());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn slash_picker_accept_extends_stale_trigger_to_live_caret(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("/valh", window, cx);
                input.set_selected_range(5..5, cx);
            });
            v.accept_slash_command_with_trigger(
                multibot_proto::SlashCommandItem {
                    name: "valentin-mode".into(),
                    trigger: "/".into(),
                    description: String::new(),
                    source: "skill".into(),
                    opens_in_terminal: false,
                },
                Some(crate::slash_picker::SlashTrigger {
                    mode: crate::slash_picker::TriggerMode::Slash,
                    start_byte: 0,
                    end_byte: 4,
                    query: "val".into(),
                }),
                window,
                cx,
            );
        });
        window.render_frame(cx);
        let v = view.read(cx);
        let input = v.inputs.prompt_input.read(cx);
        assert_eq!(input.value().as_ref(), "/valentin-mode ");
        assert_eq!(input.tokens().len(), 1);
        assert!(!v.slash_picker_state.is_open());
    })
    .unwrap();
}

#[gpui_kit::test]
fn composer_skill_tokens_preserve_text_mentions_arguments_and_selection(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("@Helper /pl argument", window, cx);
                input
                    .replace_range_with_token(
                        0..7,
                        input::InlineToken::new("host:codex:bot", "@Helper"),
                        window,
                        cx,
                    )
                    .unwrap();
            });
            let trigger =
                crate::slash_picker::detect_trigger("@Helper /pl argument", 11, AgentKind::Claude)
                    .unwrap();
            v.accept_slash_command_with_trigger(
                multibot_proto::SlashCommandItem {
                    name: "plan".into(),
                    trigger: "/".into(),
                    description: String::new(),
                    source: "builtin".into(),
                    opens_in_terminal: false,
                },
                Some(trigger),
                window,
                cx,
            );
            let input = v.inputs.prompt_input.read(cx);
            assert_eq!(input.value().as_ref(), "@Helper /plan argument");
            assert_eq!(input.tokens().len(), 2);
            assert_eq!(input.tokens()[1].token().id().as_ref(), "skill:plan");
            assert_eq!(v.bound_mention_prompt(cx), "@Helper{bot} /plan argument");
            cx.notify();
        });
        window.render_frame(cx);
        let painted = gpui_kit::base::test_support::texts(window);
        assert!(painted.iter().any(|t| t.text() == "@Helper"));
        assert!(painted.iter().any(|t| t.text() == "/plan"));
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.select_all(window, cx))
        });
        window.render_frame(cx);
        window.press("ctrl-z", cx);
        window.press("ctrl-y", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).bound_mention_prompt(cx),
            "@Helper{bot} /plan argument"
        );
        for (current, name, trigger, expected) in [
            ("hello", "foo_bar", "/", "hello /foo_bar "),
            ("", "plugin:plan", "/", "/plugin:plan "),
            ("", "verify", "$", "$verify "),
        ] {
            view.update(cx, |v, cx| {
                v.inputs
                    .prompt_input
                    .update(cx, |input, cx| input.set_value(current, window, cx));
                v.accept_slash_command_with_trigger(
                    multibot_proto::SlashCommandItem {
                        name: name.into(),
                        trigger: trigger.into(),
                        description: String::new(),
                        source: "skill".into(),
                        opens_in_terminal: false,
                    },
                    None,
                    window,
                    cx,
                );
                assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), expected);
                assert_eq!(v.bound_mention_prompt(cx), expected);
            });
            window.render_frame(cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn session_mentions_route_to_each_target_host_and_keep_same_host_sender_id(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel();
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = |id: &str, title: &str| SessionSummary {
                id: id.into(), title: title.into(), agent: AgentKind::Claude, ..Default::default()
            };
            let source = session("shared-id", "Valentin");
            let local = session("local", "Local");
            // Daemon-local IDs can coincide across hosts, including the sender's ID.
            let remote = session("shared-id", "Inne");
            let remote_local = session("local", "Remote Local");
            v.connection.host_sessions = vec![
                ("valentin@contabo".into(), source.clone()),
                ("valentin@contabo".into(), local),
                ("inne@contabo".into(), remote.clone()),
                ("inne@contabo".into(), remote_local),
            ];
            v.connection.host_txs.insert("valentin@contabo".into(), tx_a);
            v.connection.host_txs.insert("inne@contabo".into(), tx_b);
            v.selection.selected_session = Some(source.clone());
            v.selection.selected_session_host = Some("valentin@contabo".into());
            let targets = v.mention_targets();
            assert_eq!(targets.len(), 4);
            assert!(targets.iter().any(|t| t.name == "Inne" && t.detail.contains("inne@contabo")));
            let text = "@Inne @Inne @Local @Remote Local\n> @Valentin\n`@Valentin`";
            v.dispatch_text_prompt_for_session("valentin@contabo", source, text.into(), None, false, cx);
            let mut deliveries_a = Vec::new();
            while let Ok(request) = rx_a.try_recv() {
                if let ClientRequest::SendCrossSession { from_session_id, target_session_id, text: body } = request {
                    deliveries_a.push((from_session_id, target_session_id));
                    assert_eq!(body, text);
                }
            }
            assert_eq!(deliveries_a, vec![("shared-id".into(), "local".into())]);
            let mut deliveries_b = Vec::new();
            while let Ok(request) = rx_b.try_recv() {
                if let ClientRequest::SendCrossSession { from_session_id, target_session_id, text: body } = request {
                    deliveries_b.push((from_session_id, target_session_id));
                    assert_eq!(body, text);
                }
            }
            assert_eq!(deliveries_b, vec![
                ("valentin@contabo:shared-id".into(), "shared-id".into()),
                ("valentin@contabo:shared-id".into(), "local".into()),
            ]);
            v.selection.selected_session = Some(remote.clone());
            v.selection.selected_session_host = Some("inne@contabo".into());
            v.dispatch_text_prompt_for_session("inne@contabo", remote, "@Valentin hello".into(), None, false, cx);
            assert!(matches!(rx_a.try_recv(), Ok(ClientRequest::SendCrossSession { from_session_id, target_session_id, .. })
                if from_session_id == "inne@contabo:shared-id" && target_session_id == "shared-id"));
            assert!(!std::iter::from_fn(|| rx_b.try_recv().ok()).any(|r| matches!(r, ClientRequest::SendCrossSession { .. })));
        });
    }).unwrap();
}

#[gpui_kit::test]
fn a_mention_from_a_local_chat_carries_the_name_of_this_computer(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let source = SessionSummary { id: "source".into(), title: "Source".into(), ..Default::default() };
            let target = SessionSummary { id: "postbox".into(), title: "Postbox".into(), ..Default::default() };
            v.connection.host_sessions = vec![("localhost".into(), source.clone()), ("VPS Contabo".into(), target)];
            v.connection.host_txs.insert("VPS Contabo".into(), tx);
            v.selection.selected_session = Some(source.clone());
            v.selection.selected_session_host = Some("localhost".into());
            v.dispatch_text_prompt_for_session("localhost", source, "@Postbox hello".into(), None, false, cx);
            let expected = format!("{}:source", multibot_proto::local_machine_name());
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendCrossSession { from_session_id, target_session_id, .. })
                if from_session_id == expected && target_session_id == "postbox"));
        });
    }).unwrap();
}

#[gpui_kit::test]
fn session_mentions_show_delivery_feedback_without_normal_send_notices(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let source = SessionSummary { id: "source".into(), title: "Source".into(), ..Default::default() };
            let target = SessionSummary { id: "postbox".into(), title: "Postbox".into(), agent: AgentKind::Antigravity, ..Default::default() };
            v.connection.host_sessions = vec![("host-a".into(), source.clone()), ("host-b".into(), target)];
            v.connection.host_txs.insert("host-b".into(), tx);
            v.selection.selected_session = Some(source.clone());
            v.selection.selected_session_host = Some("host-a".into());
            v.dispatch_text_prompt_for_session("host-a", source, "@Postbox hello".into(), None, false, cx);
            assert!(matches!(rx.try_recv(), Ok(ClientRequest::SendCrossSession { target_session_id, .. }) if target_session_id == "postbox"));
            v.notice = None;
            v.handle_daemon_server_event_with_hint("host-b", ServerEvent::SendAccepted {
                queue_id: None, client_request_id: None,
                session_id: "postbox".into(), detail: "cross_session: dispatched agy".into(),
            }, false, cx);
            assert!(v.notice.is_none());
            v.handle_daemon_server_event_with_hint("host-b", ServerEvent::Error {
                code: "cross_session_failed".into(), message: "postbox: session busy".into(),
            }, false, cx);
            assert_eq!(v.notice.as_deref(), Some("Could not deliver to Postbox: session busy"));
            v.notice = None;
            v.handle_daemon_server_event_with_hint("host-a", ServerEvent::SendAccepted {
                queue_id: None, client_request_id: None,
                session_id: "source".into(), detail: "dispatched claude".into(),
            }, false, cx);
            assert!(v.notice.is_none());
        });
    }).unwrap();
}

#[gpui_kit::test]
fn composer_pickers_overlay_the_chat_without_moving_it(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let sender = SessionSummary {
                id: "overlay-sender".into(),
                agent: AgentKind::Claude,
                title: "Sender".into(),
                ..Default::default()
            };
            let target = SessionSummary {
                id: "overlay-target".into(),
                title: "Target".into(),
                ..Default::default()
            };
            v.connection.sessions = vec![sender.clone(), target];
            v.selection.selected_session = Some(sender);
            v.history.messages = (0..12)
                .map(|i| ChatMessage {
                    id: format!("overlay-msg-{i}"),
                    role: if i % 2 == 0 {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    text: format!("overlay message {i}"),
                    ..Default::default()
                })
                .collect();
            cx.notify();
        });
        for (keys, picker, item, expected) in [
            (&["/", "p", "l"][..], "slash-picker", "slash-item-0", "/plan "),
            (&["@", "t", "a"][..], "mention-picker", "mention-item-0", "@Target "),
        ] {
            view.update(cx, |v, cx| {
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            // The composer height is measured during paint, so settle it before reading.
            window.render_frame(cx);
            window.render_frame(cx);
            let composer_height = view.read(cx).chat_state.composer_height;
            let scroll = window.find("chat-scroll").bounds();
            let pill = window.find("chat-composer-pill").bounds();
            for key in keys {
                window.press(key, cx);
            }
            window.render_frame(cx);
            window.render_frame(cx);
            let popup = window.find(picker);
            assert!(popup.visible(), "{picker}");
            let popup = popup.bounds();
            assert!(popup.bottom() <= pill.top(), "{picker} floats above the composer");
            assert_eq!((popup.left(), popup.right()), (pill.left(), pill.right()), "{picker}");
            assert_eq!(
                view.read(cx).chat_state.composer_height,
                composer_height,
                "{picker} must not grow the composer and push the chat up"
            );
            assert_eq!(window.find("chat-scroll").bounds(), scroll, "{picker}");
            assert_eq!(window.find("chat-composer-pill").bounds(), pill, "{picker}");
            window.click(item, cx);
            window.render_frame(cx);
            let v = view.read(cx);
            assert!(!v.slash_picker_state.is_open() && !v.mention_picker_state.is_open());
            assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), expected);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn slash_usage_counts_sends_and_picks_and_survives_a_restart(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("multibot-slash-habit-{}", std::process::id()));
    let path = dir.join("settings.json");
    let commands: Vec<_> = ["pstack:poteto-help", "pstack:poteto-mode"]
        .into_iter()
        .map(|name| multibot_proto::SlashCommandItem {
            name: name.into(),
            description: String::new(),
            trigger: "/".into(),
            source: "plugin_skill".into(),
            opens_in_terminal: false,
        })
        .collect();
    let count = |v: &MultibotView, name: &str| {
        v.settings
            .slash_command_usage
            .get(name)
            .map_or(0, |usage| usage.count)
    };
    let first_row = |v: &MultibotView| v.slash_picker_state.filtered[0].name.clone();

    let (handle, view) = open_test_chat_window(cx);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(path.clone());
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(SessionSummary {
                id: "slash-habit".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            v.slash_picker_state
                .set_daemon_commands(AgentKind::Claude, commands.clone());
            for _ in 0..3 {
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("/poteto-mode fix /tmp", window, cx)
                });
                v.send_current_prompt(window, cx);
            }
            assert_eq!(count(v, "poteto-mode"), 3);
            assert_eq!(v.settings.slash_command_usage.len(), 1);

            // Quoting a message that names a command is not using it.
            v.quote_snippet("run /plan first".into(), window, cx);
            v.send_current_prompt(window, cx);
            assert_eq!(count(v, "plan"), 0);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
        });
        window.render_frame(cx);

        // One keyboard pick of the other skill counts once and does not take over the top row.
        for key in ["/", "p", "o", "t", "down", "enter"] {
            window.press(key, cx);
            window.render_frame(cx);
        }
        assert_eq!(count(view.read(cx), "poteto-help"), 1);
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        });
        for key in ["/", "p", "o", "t"] {
            window.press(key, cx);
            window.render_frame(cx);
        }
        assert_eq!(first_row(view.read(cx)), "pstack:poteto-mode");
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/pstack:poteto-mode "
        );
    })
    .unwrap();

    let saved = multibot_core::MultibotSettings::load_from(&path).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(saved.slash_command_usage["poteto-mode"].count, 4);
    assert_eq!(saved.slash_command_usage["poteto-help"].count, 1);

    // A fresh process starts from the saved file.
    cx.update(|cx| cx.set_global(SharedAppStore::new(saved)));
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, _| {
            v.slash_picker_state
                .set_daemon_commands(AgentKind::Claude, commands);
            v.slash_picker_state
                .sync_from_composer("/pot", 4, AgentKind::Claude);
            assert_eq!(first_row(v), "pstack:poteto-mode");
        });
    })
    .unwrap();
}
