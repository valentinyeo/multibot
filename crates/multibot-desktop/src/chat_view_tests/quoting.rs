use super::*;

#[test]
fn compose_quoted_reply_caps_at_10_lines_and_hoists_skill_not_filepath() {
    let twelve_lines = (1..=12)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let block = format_quote_block(&twelve_lines);
    let lines: Vec<&str> = block.lines().collect();
    assert_eq!(lines.len(), 11);
    assert_eq!(lines[0], "> line 1");
    assert_eq!(lines[9], "> line 10");
    assert_eq!(lines[10], "> …");

    // MUBO-457: leading /skill hoisted above quote.
    assert_eq!(
        compose_quoted_reply(Some("error here"), "/pstack:poteto-help why?\nmore details"),
        "/pstack:poteto-help why?\n> error here\n\nmore details"
    );
    assert_eq!(
        compose_quoted_reply(Some("error here"), "/plan"),
        "/plan\n> error here"
    );

    // File paths like /tmp/foo or /usr/bin/env MUST NOT be hoisted.
    assert_eq!(
        compose_quoted_reply(Some("error here"), "/tmp/foo/bar.txt check this"),
        "> error here\n\n/tmp/foo/bar.txt check this"
    );
    assert_eq!(
        compose_quoted_reply(Some("error here"), "/usr/bin/env bash"),
        "> error here\n\n/usr/bin/env bash"
    );
    assert_eq!(compose_quoted_reply(Some("quoted"), "   "), "");
}

#[test]
fn parse_quoted_message_and_source_match() {
    let composed = compose_quoted_reply(Some("First line\nSecond line"), "My reply");
    let parsed = parse_quoted_message(&composed).expect("should parse quote");
    assert_eq!(parsed.preview, "First line");
    assert_eq!(parsed.body, "My reply");
    assert!(quote_source_matches(
        "First   line\nSecond line extra",
        &parsed.source
    ));

    // Standalone blockquote with no blank line + body rejected.
    assert!(parse_quoted_message("> just a quote").is_none());
    assert!(parse_quoted_message("> quote\nno blank line").is_none());
}

#[gpui_kit::test]
fn live_escape_closes_find_action_menu_focused_nav_and_reply_quote_with_composer_focused(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-esc".into(),
                agent: AgentKind::Claude,
                title: "Escape Test".into(),
                ..Default::default()
            });
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::User,
                    text: "First message".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::Assistant,
                    text: "Second assistant message".into(),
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

        // 1. Ctrl+F -> Escape closes Find even while composer is focused
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).chat_state.find_open,
            "Escape must close Chat Find even while composer is focused"
        );

        // 2. Empty composer Up -> r opens reactions; Escape closes menu,
        //    second Escape clears focused message nav.
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));
        window.press("r", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.message_action_menu_open);

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));

        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, None);

        // 3. Reply quote banner dismissed by Escape while composer is focused
        view.update(cx, |v, cx| {
            v.set_reply_quote("m1".into(), "Second assistant message".into(), cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.reply_quote.is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).chat_state.reply_quote.is_none(),
            "Escape must dismiss reply quote banner while composer is focused"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn quoted_reply_with_text_blocks_renders_body_once_without_duplicate_blockquote(
    cx: &mut TestAppContext,
) {
    assert_eq!(
        strip_rendered_quote_prefix("> Original line\n\nMy reply"),
        "My reply"
    );
    assert_eq!(strip_rendered_quote_prefix("> Original line"), "");

    let (handle, view) = open_test_chat_window(cx);
    let sess = SessionSummary {
        id: "quote-blocks-1".into(),
        agent: AgentKind::Claude,
        title: "Quote Blocks".into(),
        ..Default::default()
    };
    let quoted_raw = "> Original line\n\nMy reply".to_string();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![sess.clone()];
            v.selection.selected_session = Some(sess.clone());
            v.history.messages = vec![
                ChatMessage {
                    id: "a1".into(),
                    role: MessageRole::Assistant,
                    text: "Original line".into(),
                    blocks: vec![MessageBlock::Text {
                        text: "Original line".into(),
                    }],
                    ..Default::default()
                },
                ChatMessage {
                    id: "u1".into(),
                    role: MessageRole::User,
                    text: quoted_raw.clone(),
                    blocks: vec![MessageBlock::Text { text: quoted_raw }],
                    quoted_message_id: Some("a1".into()),
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);

        assert!(
            window.try_find("quote-ref-1").is_some(),
            "compact clickable quote header must be rendered"
        );
        assert!(
            window.try_find("msg-user-text-1-0").is_some(),
            "user reply body must render consistently as user text"
        );
        assert!(
            window.try_find("msg-md-1-0").is_none(),
            "quoted user reply with MessageBlock::Text must not render raw markdown blockquote duplicate"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn collapsed_slash_quote_text_block_renders_blockquote_without_literal_prefix(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let raw = "/poteto-mode /correct > How to enforce it\n\nhow would lauren tan do this?"
                .to_string();
            v.selection.selected_session = Some(SessionSummary {
                id: "collapsed-block".into(),
                agent: AgentKind::Antigravity,
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "u-collapsed".into(),
                role: MessageRole::User,
                text: raw.clone(),
                blocks: vec![MessageBlock::Text { text: raw }],
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let rendered = texts
            .iter()
            .map(|t| t.text())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            !rendered.contains("/poteto-mode /correct >"),
            "collapsed slash quote in MessageBlock::Text must not render inline, got: {rendered}"
        );
        assert!(rendered.contains("How to enforce it"));
        assert!(rendered.contains("how would lauren tan do this?"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn message_navigation_scroll_menu_copy_reply_quote_and_focus(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = (0..30)
                .map(|i| ChatMessage {
                    id: format!("nav-{i}"),
                    role: if i % 2 == 0 {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    text: format!("Element {i}\nSecond line"),
                    ..Default::default()
                })
                .collect();
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        for index in (0..30).rev() {
            window.press("up", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(index));
            assert!(
                window.find(format!("msg-bubble-{index}")).visible(),
                "index {index}, bounds {:?}, scroll {:?}, offset {:?}",
                window.find(format!("msg-bubble-{index}")).bounds(),
                view.read(cx).chat_state.scroll_handle.bounds(),
                view.read(cx).chat_state.scroll_handle.offset()
            );
        }
        window.press("up", cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(0));
        for index in 1..30 {
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(index));
        }
        window.press("down", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert_eq!(view.read(cx).chat_state.focused_message_idx, None);
        window.press("up", cx);
        window.press("ctrl-c", cx);
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            "Element 29\nSecond line"
        );
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(29));
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .reply_quote
                .as_ref()
                .unwrap()
                .message_id,
            "nav-29"
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        view.update(cx, |v, cx| {
            v.chat_state.reply_quote = None;
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        window.right_click("msg-bubble-29", cx);
        window.click("message-action-2", cx);
        window.render_frame(cx);
        let input = view.read(cx).inputs.prompt_input.read(cx);
        assert_eq!(input.tokens().len(), 1);
        assert_eq!(input.tokens()[0].token().id().as_ref(), "quote:1");
        assert_eq!(input.value().as_ref(), "“Element 29 Second line” ");
        assert_eq!(
            view.read(cx).chat_state.quoted_snippets[0].full_text,
            "Element 29\nSecond line"
        );
        assert_eq!(input.cursor(), input.value().len());
        assert!(input.focus_handle(cx).is_focused(window));
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("draft", window, cx);
                input.set_selected_range(0..0, cx);
            });
        });
        window.press("up", cx);
        window.press("r", cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(29));
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "draft"
        );
    })
    .unwrap();
}

fn quote_content(text: &str, snippets: &[QuotedSnippet]) -> InputContent {
    let mut content = InputContent::new(text.to_string());
    for snippet in snippets {
        let label = snippet.inline_label();
        for (start, _) in text.match_indices(&label) {
            if content
                .tokens()
                .iter()
                .any(|span| span.range().start < start + label.len() && start < span.range().end)
            {
                continue;
            }
            content = content
                .with_token(
                    start..start + label.len(),
                    InlineToken::new(snippet.token_id(), label.clone()),
                )
                .unwrap();
        }
    }
    content
}

#[test]
fn snippet_expansion_preserves_positions_full_text_and_does_not_reexpand_source_tokens() {
    let snippets = vec![
        QuotedSnippet {
            id: 1,
            preview: "first".into(),
            full_text: "first\nsecond “次の引用”".into(),
        },
        QuotedSnippet {
            id: 2,
            preview: "next".into(),
            full_text: "次の引用".into(),
        },
    ];
    let draft = format!(
        "before {} between {} after",
        snippets[1].inline_label(),
        snippets[0].inline_label()
    );
    assert_eq!(
        compose_snippet_quotes(&quote_content(&draft, &snippets), &snippets),
        "before\n\n> 次の引用\n\nbetween\n\n> first\n> second “次の引用”\n\nafter"
    );
    assert_eq!(
        compose_snippet_quotes(&InputContent::new("  comment  "), &snippets),
        "  comment  "
    );
    assert_eq!(
        compose_snippet_quotes(&InputContent::new("“次の引用” plain"), &snippets),
        "“次の引用” plain"
    );
    let long = QuotedSnippet {
        id: 3,
        preview: "line".into(),
        full_text: (0..20)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    let expanded = compose_snippet_quotes(
        &quote_content(&long.inline_label(), std::slice::from_ref(&long)),
        &[long],
    );
    assert_eq!(expanded.lines().count(), 20);
    assert!(expanded.ends_with("> line 19"));
}

#[test]
fn mixed_quote_and_mention_tokens_expand_in_reverse_byte_order() {
    let snippet = QuotedSnippet {
        id: 1,
        preview: String::new(),
        full_text: "selected @Other unchanged".into(),
    };
    let draft = format!("é @Other {} @Other", snippet.inline_label());
    let mut content = quote_content(&draft, std::slice::from_ref(&snippet));
    for (start, _) in draft.match_indices("@Other") {
        if content
            .tokens()
            .iter()
            .any(|span| span.range().contains(&start))
        {
            continue;
        }
        content = content
            .with_token(
                start..start + "@Other".len(),
                InlineToken::new("host:claude:other", "@Other"),
            )
            .unwrap();
    }
    assert_eq!(
        compose_snippet_quotes(&content, &[snippet]),
        "é @Other{other}\n\n> selected @Other unchanged\n\n@Other{other}"
    );
}

#[gpui_kit::test]
fn quoted_mentions_stay_exact_while_plain_composer_mentions_bind(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![SessionSummary {
                id: "target".into(),
                title: "Other".into(),
                ..Default::default()
            }];
            v.quote_snippet("selected @Other unchanged".into(), window, cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.replace("reply @Other", window, cx));
            assert_eq!(
                v.bound_mention_prompt(cx),
                "> selected @Other unchanged\n\nreply @Other{target}"
            );
        });
    })
    .unwrap();
}

#[test]
fn quote_labels_are_abbreviated_control_free_and_start_at_selected_words() {
    let snippet = QuotedSnippet {
        id: 1,
        preview: String::new(),
        full_text: "  Dead-vertical\tVibrant\nVerticons and more\u{0000}\u{2028}\u{2029} ".into(),
    };
    assert_eq!(snippet.inline_label(), "“Dead-vertical Vibrant Verticons…”");
    let content = quote_content(&snippet.inline_label(), std::slice::from_ref(&snippet));
    assert_eq!(content.tokens().len(), 1);
    let short = QuotedSnippet {
        full_text: "short\u{0000} quote".into(),
        ..snippet
    };
    assert_eq!(short.inline_label(), "“short quote”");
    quote_content(&short.inline_label(), &[short]);
}

#[gpui_kit::test]
fn highlighted_quotes_use_shortcut_and_pill_and_send_in_commentary_order(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(SessionSummary {
                id: "snippet-chat".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "source".into(),
                role: MessageRole::Assistant,
                text: "First highlighted passage.\n\nSecond highlighted passage.".into(),
                ..Default::default()
            }];
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Before ", window, cx);
                input.set_selected_range(7..7, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        let first = select_chat_line(window, cx, "First highlighted passage.");
        assert!(window.find("selection-quote-pill").visible());
        view.update(cx, |v, _| v.chat_state.focused_message_idx = Some(0));
        window.press("ctrl-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            first.trim_end()
        );
        window.press("ctrl-alt-l", cx);
        assert!(
            view.read(cx).chat_state.quoted_snippets.is_empty(),
            "AltGr must not quote"
        );
        window.press("ctrl-l", cx);
        window.render_frame(cx);
        assert!(window.try_find("quote-chip-1").is_none());
        assert!(window.try_find("quoted-snippets").is_none());
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).tokens()[0]
                .token()
                .id()
                .as_ref(),
            "quote:1"
        );
        assert!(view.read(cx).chat_state.selection_quote_popover.is_none());
        window.input("Between ", cx);
        let second = select_chat_line(window, cx, "Second highlighted passage.");
        window.click("selection-quote-pill", cx);
        window.input("After", cx);
        assert_eq!(view.read(cx).chat_state.quoted_snippets.len(), 2);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Before “First highlighted passage.” Between “Second highlighted passage.” After"
        );
        window.press("enter", cx);
        let prompt = std::iter::from_fn(|| rx.try_recv().ok())
            .find_map(|request| match request {
                ClientRequest::SendPrompt { text, .. } => Some(text),
                _ => None,
            })
            .expect("sent prompt");
        assert_eq!(
            prompt,
            format!(
                "Before\n\n> {}\n\nBetween\n\n> {}\n\nAfter",
                first.trim().replace('\n', "\n> "),
                second.trim().replace('\n', "\n> ")
            )
        );
        assert!(view.read(cx).chat_state.quoted_snippets.is_empty());
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn context_quote_and_reply_use_captured_highlight_not_message_start(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "selected-context".into(), role: MessageRole::Assistant,
                text: "Wrong beginning of the message.\n\nExact highlighted words from later in the message.".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        let selected = select_chat_line(window, cx, "Exact highlighted words from later in the message.");
        window.right_click("msg-bubble-0", cx);
        assert_eq!(view.read(cx).chat_state.context_menu_selected_text.as_deref(), Some(selected.as_str()));
        TextSelection::clear(window, cx);
        window.click("message-action-2", cx);
        assert_eq!(view.read(cx).chat_state.quoted_snippets[0].full_text, selected.trim());
        let token = view.read(cx).inputs.prompt_input.read(cx).tokens()[0].token().clone();
        assert!(token.label().starts_with("“Exact highlighted words"));
        assert!(token.label().ends_with("…”"));
        assert!(view.read(cx).chat_state.context_menu_selected_text.is_none());
        let selected = select_chat_line(window, cx, "Exact highlighted words from later in the message.");
        window.right_click("msg-bubble-0", cx);
        TextSelection::clear(window, cx);
        window.click("message-action-1", cx);
        assert_eq!(view.read(cx).chat_state.reply_quote.as_ref().unwrap().full_text, selected.trim());
        assert!(view.read(cx).chat_state.context_menu_selected_text.is_none());
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| input.set_value("", window, cx));
        });
        let selected = select_chat_line(window, cx, "Exact highlighted words from later in the message.");
        window.right_click("msg-bubble-0", cx);
        TextSelection::clear(window, cx);
        window.press("down", cx);
        window.press("enter", cx);
        assert_eq!(view.read(cx).chat_state.quoted_snippets.last().unwrap().full_text, selected.trim());
    }).unwrap();
}

#[gpui_kit::test]
fn context_copy_uses_highlight_and_falls_back_to_the_whole_message(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let full = "Opening paragraph.\n\nOnly these highlighted words.";
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "copy-context".into(),
                role: MessageRole::Assistant,
                text: full.into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);

        // The second pass leaves only the text saved on right-click.
        for clear_highlight in [false, true] {
            cx.write_to_clipboard(ClipboardItem::new_string("stale".into()));
            select_chat_line(window, cx, "Only these highlighted words.");
            window.right_click("msg-bubble-0", cx);
            if clear_highlight {
                TextSelection::clear(window, cx);
            }
            window.click("message-action-0", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                "Only these highlighted words."
            );
            assert_eq!(view.read(cx).notice.as_deref(), Some("Copied selection."));
            window.render_frame(cx);
        }

        TextSelection::clear(window, cx);
        window.right_click("msg-bubble-0", cx);
        window.click("message-action-0", cx);
        assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), full);
        assert_eq!(view.read(cx).notice.as_deref(), Some("Copied message."));
    })
    .unwrap();
}

#[gpui_kit::test]
fn backspace_removes_quote_and_never_sends_deleted_text(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(SessionSummary {
                id: "deleted-quote".into(),
                ..Default::default()
            });
            v.quote_snippet("deleted whole-message beginning".into(), window, cx);
        });
        window.render_frame(cx);
        window.press("backspace", cx);
        window.press("backspace", cx);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .tokens()
                .is_empty()
        );
        view.update(cx, |v, cx| {
            v.quote_snippet("exact selected words".into(), window, cx)
        });
        window.input("my reply", cx);
        window.press("enter", cx);
        let prompt = std::iter::from_fn(|| rx.try_recv().ok())
            .find_map(|request| match request {
                ClientRequest::SendPrompt { text, .. } => Some(text),
                _ => None,
            })
            .expect("sent prompt");
        assert_eq!(prompt, "> exact selected words\n\nmy reply");
        assert_eq!(
            parse_quoted_message(&prompt).unwrap().preview,
            "exact selected words"
        );
        window.render_frame(cx);
        assert!(window.find("quote-ref-0").visible());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text().contains("exact selected words"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn queued_quoted_message_is_clean_top_aligned_and_edits_the_raw_prompt(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let raw = "> Built **[MBRU-155](https://app.hypertask.ai/detail/project-14063/155)**\n>\n> - **Design...\n\nmy clean reply";
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "queued-quote".into(),
                agent: AgentKind::Claude,
                working: true,
                ..Default::default()
            };
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session);
            v.outbox.persist_outbox_to_disk = false;
            v.outbox.shared_chat_outbox.lock().unwrap().persist_to_disk = false;
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value(raw, window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        window.click("send-prompt", cx);
        window.render_frame(cx);
        let row = window.find("queue-row-0").bounds();
        let quote = window.find("queue-entry-0-quote").bounds();
        let body = window.find("queue-entry-0-body").bounds();
        assert!(window.try_find("queue-badge-0").is_none());
        assert!(body.top() > quote.top());
        assert!(body.top() >= quote.bottom());
        assert_eq!(quote.left(), row.left());
        assert_eq!(body.left(), row.left());
        for id in ["queue-send-0", "queue-edit-0", "queue-remove-0"] {
            let button = window.find(id).bounds();
            assert_eq!(button.size, gpui_kit::size(px(24.0), px(24.0)), "{id}");
            assert!(button.top() <= row.top() + px(4.0), "{id}");
        }
        let texts = gpui_kit::base::test_support::texts(window);
        let queue_texts: Vec<_> = texts
            .iter()
            .filter(|t| t.path().contains(&"queued-messages-bar".into()))
            .collect();
        assert!(!queue_texts.is_empty());
        assert!(queue_texts.iter().all(|t| !t.text().contains('>')
            && !t.text().contains("**")
            && !t.text().contains("https://")));
        assert!(
            queue_texts
                .iter()
                .any(|t| t.path().contains(&"queue-entry-0-quote".into())
                    && t.text() == "Built MBRU-155")
        );
        assert!(queue_texts.iter().any(
            |t| t.path().contains(&"queue-entry-0-body".into()) && t.text() == "my clean reply"
        ));
        let heading = queue_texts
            .iter()
            .find(|t| t.text() == "Queued messages · 1")
            .unwrap();
        assert_eq!(row.left(), heading.bounds().left());
        assert!(
            queue_texts
                .iter()
                .all(|t| !t.text().starts_with("Queued") || t.text() == "Queued messages · 1"),
            "the header is the only queued status"
        );
        assert_eq!(
            view.read(cx)
                .outbox
                .shared_chat_outbox
                .lock()
                .unwrap()
                .outbox
                .entries[0]
                .text,
            raw
        );
        window.click("queue-edit-0", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            raw
        );
        assert!(window.try_find("queued-messages-bar").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn daemon_queued_previews_clean_quotes_and_keep_plain_follow_ups(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "daemon-queued-quotes".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let row = |id: &str, text: &str| QueuedTrayRow {
                message_id: id.into(),
                preview: text.into(),
                full_text: text.into(),
            };
            v.chat_state.queued_prompts.insert(
                v.session_key_for(&session),
                vec![
                    row("quoted", "> Built **[MBRU-155](https://example.com)**\n>\n> - **Design...\n\nmy clean reply"),
                    row("plain", "plain\n follow-up"),
                    row("incomplete", "> **Missing**\n> `separator`\nreply"),
                ],
            );
            v.selection.selected_session = Some(session);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("queue-preview-0-quote").visible());
        assert!(window.find("queue-preview-0-body").bounds().top() > window.find("queue-preview-0-quote").bounds().top());
        let texts = gpui_kit::base::test_support::texts(window);
        for (id, expected) in [
            ("queue-preview-0-quote", "Built MBRU-155"),
            ("queue-preview-0-body", "my clean reply"),
            ("queue-preview-1-body", "plain follow-up"),
            ("queue-preview-2-body", "Missing separator reply"),
        ] {
            assert!(texts.iter().any(|t| t.path().contains(&id.into()) && t.text() == expected), "{id}");
        }
        assert!(texts.iter().filter(|t| t.path().contains(&"queued-messages-bar".into())).all(|t| !t.text().contains('>') && !t.text().contains("**") && !t.text().contains("https://")));
    }).unwrap();
}
