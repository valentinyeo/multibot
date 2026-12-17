use super::*;

#[test]
fn reaction_format_parse_and_stream_hiding_folds_badges() {
    // Exact FNV-1a legacy test vectors
    assert_eq!(reaction_reference("hello"), 0xa430d84680aabd0b);
    assert_eq!(reaction_reference("msg_first"), 0x6d8e353d25c5fe23);
    assert_eq!(reaction_reference("msg_second"), 0x983056b4a6c7ffef);
    assert_eq!(reaction_reference("réponse-🙂"), 0xe9f223bf60c17fff);

    let wire =
        format_reaction_message(ReactionEmoji::Like, "msg_first", "Same first words").unwrap();
    assert_eq!(wire, "👍 to: Same first words [mp:6d8e353d25c5fe23]");
    let parsed = parse_reaction_message(&wire).unwrap();
    assert_eq!(parsed.emoji, ReactionEmoji::Like);
    assert_eq!(parsed.reference, Some(0x6d8e353d25c5fe23));

    // Spoken form parses with reference == None
    let spoken = parse_reaction_message("❤️ to: Great answer").unwrap();
    assert_eq!(spoken.emoji, ReactionEmoji::Heart);
    assert_eq!(spoken.reference, None);

    // Stream hiding folds badges onto target and hides reaction user message + lone ack
    let msgs = vec![
        ChatMessage {
            id: "msg_first".into(),
            role: MessageRole::Assistant,
            text: "Same first words here".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "u_react".into(),
            role: MessageRole::User,
            text: wire,
            ..Default::default()
        },
        ChatMessage {
            id: "a_ack".into(),
            role: MessageRole::Assistant,
            text: "Glad that helped!".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "u_heart".into(),
            role: MessageRole::User,
            text: "❤️ to: Same first words".into(),
            ..Default::default()
        },
    ];
    let visible = project_visible_messages(&msgs, &HashMap::new());
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].message.id, "msg_first");
    assert_eq!(
        visible[0].reactions,
        vec![(ReactionEmoji::Like, 1), (ReactionEmoji::Heart, 1)]
    );
}

#[test]
fn double_click_like_respects_drag_selection_threshold() {
    assert!(should_toggle_double_click_like(
        2,
        (10.0, 20.0),
        (13.0, 22.0),
        200
    ));
    assert!(should_toggle_double_click_like(
        2,
        (10.0, 20.0),
        (14.0, 24.0),
        500
    ));
    // Drag > 4px -> MUST NOT trigger
    assert!(!should_toggle_double_click_like(
        2,
        (10.0, 20.0),
        (15.0, 20.0),
        100
    ));
    // Too slow (> 500ms) -> MUST NOT trigger
    assert!(!should_toggle_double_click_like(
        2,
        (10.0, 20.0),
        (10.0, 20.0),
        501
    ));
    // Single click -> MUST NOT trigger
    assert!(!should_toggle_double_click_like(
        1,
        (10.0, 20.0),
        (10.0, 20.0),
        100
    ));
}

#[test]
fn unicode_case_insensitive_find_excludes_hidden_reactions_and_aligns_visible_indices() {
    let react_wire = format_reaction_message(ReactionEmoji::Like, "m0", "Café au lait").unwrap();
    let msgs = vec![
        ChatMessage {
            id: "m0".into(),
            role: MessageRole::Assistant,
            text: "Café au lait".into(),
            ..Default::default()
        },
        // Hidden reaction + hidden lone assistant ack between m0 and m3
        ChatMessage {
            id: "u_react".into(),
            role: MessageRole::User,
            text: react_wire,
            ..Default::default()
        },
        ChatMessage {
            id: "a_ack".into(),
            role: MessageRole::Assistant,
            text: "Glad Café helped!".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "m1".into(),
            role: MessageRole::User,
            text: "Über alles".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "m2".into(),
            role: MessageRole::Assistant,
            text: "Москва".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "m3".into(),
            role: MessageRole::Assistant,
            text: "Ελλάδα".into(),
            ..Default::default()
        },
    ];

    let mut st = ChatViewState::default();
    st.open_find(&msgs, true);
    for (query, expected_vis_idx) in [
        ("CAFÉ", 0usize),
        ("über", 1usize),
        ("москва", 2usize),
        ("ελλάδα", 3usize),
    ] {
        st.update_find_query(query, &msgs, true);
        assert_eq!(
            st.find_matches,
            vec![expected_vis_idx],
            "query {query:?} must match visible index {expected_vis_idx} (excluding hidden reaction & ack)"
        );
    }

    // Quote-jump resolves to visible index (1, NOT raw index 3)
    let target = find_visible_quote_target(
        &msgs,
        &HashMap::new(),
        &HashMap::new(),
        Some("m1"),
        "Über alles",
        true,
    );
    assert_eq!(target, Some(1));
}

#[test]
fn optimistic_local_reactions_survive_daemon_echo_without_canceling() {
    let wire = format_reaction_message(ReactionEmoji::Like, "m1", "Great answer").unwrap();
    let msgs = vec![
        ChatMessage {
            id: "m1".into(),
            role: MessageRole::Assistant,
            text: "Great answer".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "u_echo".into(),
            role: MessageRole::User,
            text: wire,
            ..Default::default()
        },
    ];
    let mut local = HashMap::new();
    local.insert("m1".into(), vec![ReactionEmoji::Like]);
    let vis = project_visible_messages(&msgs, &local);
    assert_eq!(vis.len(), 1);
    assert_eq!(vis[0].reactions, vec![(ReactionEmoji::Like, 1)]);

    // Reconciling clears the confirmed optimistic entry while keeping server badge intact.
    let mut st = ChatViewState {
        local_reactions: local,
        ..Default::default()
    };
    st.reconcile_local_reactions(&msgs);
    assert!(st.local_reactions.is_empty());
    let vis_after = project_visible_messages(&msgs, &st.local_reactions);
    assert_eq!(vis_after[0].reactions, vec![(ReactionEmoji::Like, 1)]);
}

#[test]
fn reactions_and_quote_match_work_on_structured_message_block_text() {
    let block_msg = ChatMessage {
        id: "b1".into(),
        role: MessageRole::Assistant,
        text: String::new(),
        blocks: vec![MessageBlock::Text {
            text: "Answer inside block".into(),
        }],
        ..Default::default()
    };
    assert_eq!(message_visible_text(&block_msg), "Answer inside block");

    let msgs = vec![
        block_msg,
        ChatMessage {
            id: "u1".into(),
            role: MessageRole::User,
            text: format_reaction_message(ReactionEmoji::Heart, "b1", "Answer inside block")
                .unwrap(),
            ..Default::default()
        },
    ];
    let vis = project_visible_messages(&msgs, &HashMap::new());
    assert_eq!(vis.len(), 1);
    assert_eq!(vis[0].reactions, vec![(ReactionEmoji::Heart, 1)]);

    // Quote-source jump also matches structured MessageBlock::Text
    let q_target = find_visible_quote_target(
        &msgs,
        &HashMap::new(),
        &HashMap::new(),
        None,
        "Answer inside block",
        true,
    );
    assert_eq!(q_target, Some(0));
}

#[test]
fn rejects_spoofed_zero_mp_tag_and_matches_spoken_reactions_newest_first_prefix_only() {
    // Explicit [mp:0000000000000000] and malformed [mp:...] tags MUST return None
    assert!(parse_reaction_message("👍 to: Hello [mp:0000000000000000]").is_none());
    assert!(parse_reaction_message("👍 to: Hello [mp:nothex]").is_none());
    assert!(parse_reaction_message("👍 to: Hello [mp:1234]").is_none());

    // Spoofed zero tag is NOT hidden and does NOT attach to unrelated message
    let spoof_msgs = vec![
        ChatMessage {
            id: "real_msg_id".into(),
            role: MessageRole::Assistant,
            text: "Hello world".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "u_spoof".into(),
            role: MessageRole::User,
            text: "👍 to: Hello [mp:0000000000000000]".into(),
            ..Default::default()
        },
    ];
    let spoof_vis = project_visible_messages(&spoof_msgs, &HashMap::new());
    assert_eq!(spoof_vis.len(), 2);
    assert!(spoof_vis[0].reactions.is_empty());

    // Untagged spoken reaction searches newest-first by prefix, never mid-sentence .contains()
    let spoken_msgs = vec![
        ChatMessage {
            id: "old_mid".into(),
            role: MessageRole::Assistant,
            text: "We saw the quick fox".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "older_prefix".into(),
            role: MessageRole::Assistant,
            text: "the older match".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "newest_prefix".into(),
            role: MessageRole::Assistant,
            text: "the".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "u_spoken".into(),
            role: MessageRole::User,
            text: "👍 to: the".into(),
            ..Default::default()
        },
    ];
    let vis = project_visible_messages(&spoken_msgs, &HashMap::new());
    assert_eq!(vis.len(), 3);
    assert!(vis[0].reactions.is_empty());
    assert!(vis[1].reactions.is_empty());
    assert_eq!(vis[2].message.id, "newest_prefix");
    assert_eq!(vis[2].reactions, vec![(ReactionEmoji::Like, 1)]);
}

#[test]
fn double_click_rejects_triple_click_cross_bubble_and_click_drift() {
    // Triple-click MUST NOT toggle 👍
    assert!(!should_toggle_double_click_like(
        3,
        (0.0, 0.0),
        (0.0, 0.0),
        100
    ));
    assert!(!should_toggle_double_click_like(
        4,
        (0.0, 0.0),
        (0.0, 0.0),
        100
    ));

    // Valid same-bubble double-click within 4px and 500ms
    assert!(should_toggle_double_click_on_bubble(
        2,
        "m1",
        Some(("m1", 10.0, 10.0)),
        Some(("m1", 11.0, 11.0, 180)),
        (12.0, 12.0),
    ));
    // Missing prev_click -> rejected (never treated as 0ms!)
    assert!(!should_toggle_double_click_on_bubble(
        2,
        "m1",
        Some(("m1", 10.0, 10.0)),
        None,
        (10.0, 10.0),
    ));
    // Previous click on DIFFERENT bubble -> rejected
    assert!(!should_toggle_double_click_on_bubble(
        2,
        "m2",
        Some(("m2", 10.0, 10.0)),
        Some(("m1", 10.0, 10.0, 50)),
        (10.0, 10.0),
    ));
    // Click-to-click drift > 4px -> rejected even if second mousedown->mouseup was 0px
    assert!(!should_toggle_double_click_on_bubble(
        2,
        "m1",
        Some(("m1", 30.0, 10.0)),
        Some(("m1", 10.0, 10.0, 100)),
        (30.0, 10.0),
    ));
}

#[test]
fn all_three_reaction_emojis_toggle_on_and_off_cleanly_in_server_masks() {
    for emoji in ReactionEmoji::all() {
        let wire = format_reaction_message(emoji, "m1", "Great answer").unwrap();
        let msgs_on = vec![
            ChatMessage {
                id: "m1".into(),
                role: MessageRole::Assistant,
                text: "Great answer".into(),
                ..Default::default()
            },
            ChatMessage {
                id: "u1".into(),
                role: MessageRole::User,
                text: wire.clone(),
                ..Default::default()
            },
        ];
        let vis_on = project_visible_messages(&msgs_on, &HashMap::new());
        assert_eq!(vis_on.len(), 1);
        assert_eq!(vis_on[0].reactions, vec![(emoji, 1)]);

        let mut msgs_off = msgs_on;
        msgs_off.push(ChatMessage {
            id: "u2".into(),
            role: MessageRole::User,
            text: wire,
            ..Default::default()
        });
        let vis_off = project_visible_messages(&msgs_off, &HashMap::new());
        assert_eq!(vis_off.len(), 1);
        assert!(
            vis_off[0].reactions.is_empty(),
            "second {emoji:?} reaction must toggle off server badge"
        );
    }
}

#[test]
fn trailing_hidden_reaction_preserves_prose_options_while_real_user_reply_clears_them() {
    let assistant_text = "Pick one:\nA) Keep\nB) Drop";
    let reaction_wire = format_reaction_message(ReactionEmoji::Like, "a1", assistant_text).unwrap();
    let with_reaction = vec![
        ChatMessage {
            id: "a1".into(),
            role: MessageRole::Assistant,
            text: assistant_text.into(),
            ..Default::default()
        },
        ChatMessage {
            id: "u_react".into(),
            role: MessageRole::User,
            text: reaction_wire.clone(),
            ..Default::default()
        },
    ];
    let opts = detect_trailing_prose_options(&with_reaction)
        .expect("trailing hidden reaction must not erase prose options");
    assert_eq!(opts.len(), 2);
    assert_eq!(
        (opts[0].label.as_str(), opts[0].title.as_str()),
        ("A", "Keep")
    );
    assert_eq!(
        (opts[1].label.as_str(), opts[1].title.as_str()),
        ("B", "Drop")
    );

    // Even with a hidden lone assistant ack after the reaction, prose options remain active.
    let mut with_hidden_ack = with_reaction.clone();
    with_hidden_ack.push(ChatMessage {
        id: "a_ack".into(),
        role: MessageRole::Assistant,
        text: "Noted!".into(),
        ..Default::default()
    });
    assert!(detect_trailing_prose_options(&with_hidden_ack).is_some());

    // A real non-reaction user reply at the tail still clears prose options.
    let mut with_real_reply = with_reaction;
    with_real_reply.push(ChatMessage {
        id: "u_real".into(),
        role: MessageRole::User,
        text: "Let's go with A".into(),
        ..Default::default()
    });
    assert!(detect_trailing_prose_options(&with_real_reply).is_none());
}

#[gpui_kit::test]
fn live_dislike_and_heart_reaction_full_add_echo_remove_echo_lifecycle(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        for emoji in ReactionEmoji::all() {
            view.update(cx, |v, cx| {
                v.chat_state.local_reactions.clear();
                v.chat_state.local_reaction_removals.clear();
                v.history.messages = vec![ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::Assistant,
                    text: "Great answer".into(),
                    ..Default::default()
                }];
                v.toggle_local_reaction("m1", "Great answer", emoji, cx);
            });
            window.render_frame(cx);

            // Optimistic badge visible
            let vis_opt = project_visible_messages_with_overrides(
                &view.read(cx).history.messages,
                &view.read(cx).chat_state.local_reactions,
                &view.read(cx).chat_state.local_reaction_removals,
                true,
            );
            assert_eq!(vis_opt[0].reactions, vec![(emoji, 1)]);

            // Daemon echoes add -> reconcile clears local_reactions, server badge intact
            let wire = format_reaction_message(emoji, "m1", "Great answer").unwrap();
            view.update(cx, |v, cx| {
                v.history.messages.push(ChatMessage {
                    id: "u_add".into(),
                    role: MessageRole::User,
                    text: wire.clone(),
                    ..Default::default()
                });
                let msgs = v.history.messages.clone();
                v.chat_state.reconcile_local_reactions(&msgs);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(view.read(cx).chat_state.local_reactions.is_empty());
            assert!(view.read(cx).chat_state.local_reaction_removals.is_empty());
            assert_eq!(
                project_visible_messages(&view.read(cx).history.messages, &HashMap::new())[0]
                    .reactions,
                vec![(emoji, 1)]
            );

            // User toggles OFF -> optimistic removal hides badge
            view.update(cx, |v, cx| {
                v.toggle_local_reaction("m1", "Great answer", emoji, cx);
            });
            window.render_frame(cx);
            assert!(
                project_visible_messages_with_overrides(
                    &view.read(cx).history.messages,
                    &view.read(cx).chat_state.local_reactions,
                    &view.read(cx).chat_state.local_reaction_removals,
                    true
                )[0]
                .reactions
                .is_empty()
            );

            // Daemon echoes removal -> reconcile clears local_reaction_removals, zero phantom badges
            view.update(cx, |v, cx| {
                v.history.messages.push(ChatMessage {
                    id: "u_rem".into(),
                    role: MessageRole::User,
                    text: wire,
                    ..Default::default()
                });
                let msgs = v.history.messages.clone();
                v.chat_state.reconcile_local_reactions(&msgs);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(
                view.read(cx).chat_state.local_reactions.is_empty(),
                "local_reactions must be empty after {emoji:?} remove echo"
            );
            assert!(
                view.read(cx).chat_state.local_reaction_removals.is_empty(),
                "local_reaction_removals must be empty after {emoji:?} remove echo"
            );
            assert!(
                project_visible_messages(&view.read(cx).history.messages, &HashMap::new())[0]
                    .reactions
                    .is_empty(),
                "fresh projection must have zero phantom badges after {emoji:?} toggle-off"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn trailing_hidden_reaction_keeps_question_prompt_and_prose_options_active_and_dual_blocks_have_unique_ids(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        // 1. Hidden reaction at tail of messages must NOT lock out active QuestionPrompt
        let react_wire =
            format_reaction_message(ReactionEmoji::Like, "a-qp", "Please pick an option").unwrap();
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-tail-react".into(),
                agent: AgentKind::Claude,
                title: "Tail React".into(),
                ..Default::default()
            });
            v.history.messages = vec![
                ChatMessage {
                    id: "a-qp".into(),
                    role: MessageRole::Assistant,
                    text: "Please pick an option".into(),
                    blocks: vec![MessageBlock::QuestionPrompt {
                        prompt_id: "p-active".into(),
                        provider: "claude".into(),
                        questions: vec![PromptQuestion {
                            question: "Choose one".into(),
                            header: "Choice".into(),
                            multi_select: false,
                            options: vec![
                                PromptOption {
                                    label: "Yes".into(),
                                    description: "".into(),
                                },
                                PromptOption {
                                    label: "No".into(),
                                    description: "".into(),
                                },
                            ],
                        }],
                    }],
                    ..Default::default()
                },
                ChatMessage {
                    id: "u-react".into(),
                    role: MessageRole::User,
                    text: react_wire,
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window.try_find("opt-card-0-0").is_some(),
            "trailing hidden reaction must not lock out QuestionPrompt option cards"
        );
        assert!(window.try_find("opt-other-0").is_some());

        // 2. Trailing hidden reaction also keeps prose A)/B) option cards rendered
        let prose_text = "Pick one:\nA) Keep\nB) Drop";
        let prose_react =
            format_reaction_message(ReactionEmoji::Heart, "a-prose", prose_text).unwrap();
        view.update(cx, |v, cx| {
            v.history.messages = vec![
                ChatMessage {
                    id: "a-prose".into(),
                    role: MessageRole::Assistant,
                    text: prose_text.into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "u-prose-react".into(),
                    role: MessageRole::User,
                    text: prose_react,
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("prose-opt-0").is_some());
        assert!(window.try_find("prose-opt-1").is_some());

        // 3. Two QuestionPrompt blocks + two box-drawing Text blocks in the SAME latest
        //    assistant message must produce distinct, non-colliding ElementIds.
        let box_tbl = "┌───┬───┐\n│ K │ V │\n├───┼───┤\n│ a │ 1 │\n└───┴───┘";
        view.update(cx, |v, cx| {
            v.chat_state.answered_prompts.clear();
            v.chat_state.answered_questions.clear();
            v.history.messages = vec![ChatMessage {
                id: "a-dual".into(),
                role: MessageRole::Assistant,
                text: String::new(),
                blocks: vec![
                    MessageBlock::QuestionPrompt {
                        prompt_id: "p-block-0".into(),
                        provider: "claude".into(),
                        questions: vec![PromptQuestion {
                            question: "First prompt block".into(),
                            header: "B0".into(),
                            multi_select: false,
                            options: vec![
                                PromptOption {
                                    label: "B0 Opt1".into(),
                                    description: "".into(),
                                },
                                PromptOption {
                                    label: "B0 Opt2".into(),
                                    description: "".into(),
                                },
                            ],
                        }],
                    },
                    MessageBlock::QuestionPrompt {
                        prompt_id: "p-block-1".into(),
                        provider: "claude".into(),
                        questions: vec![PromptQuestion {
                            question: "Second prompt block".into(),
                            header: "B1".into(),
                            multi_select: false,
                            options: vec![
                                PromptOption {
                                    label: "B1 Opt1".into(),
                                    description: "".into(),
                                },
                                PromptOption {
                                    label: "B1 Opt2".into(),
                                    description: "".into(),
                                },
                            ],
                        }],
                    },
                    MessageBlock::Text {
                        text: box_tbl.into(),
                    },
                    MessageBlock::Text {
                        text: box_tbl.into(),
                    },
                ],
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);

        // Primary block uses opt-card-0-0 / opt-other-0; secondary uses opt-card-b1-0-0 / opt-other-b1-0
        assert!(window.try_find("opt-card-0-0").is_some());
        assert!(window.try_find("opt-other-0").is_some());
        assert!(window.try_find("opt-card-b1-0-0").is_some());
        assert!(window.try_find("opt-other-b1-0").is_some());

        // Two Text blocks with box-drawing tables produce distinct scoped IDs
        assert!(window.try_find("expand-table-box-msg-md-0-2-0").is_some());
        assert!(window.try_find("expand-table-box-msg-md-0-3-0").is_some());

        // Clicking primary opt-card-0-0 answers ONLY p-block-0 (not shadowed by p-block-1!)
        window.click("opt-card-0-0", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .chat_state
                .answered_prompts
                .contains("p-block-0")
        );
        assert!(
            !view
                .read(cx)
                .chat_state
                .answered_prompts
                .contains("p-block-1")
        );
    })
    .unwrap();
}

#[test]
fn reaction_hides_plain_text_block_assistant_ack_but_preserves_tool_use() {
    let base_msg = ChatMessage {
        id: "a1".into(),
        role: MessageRole::Assistant,
        text: "Hello world".into(),
        blocks: vec![MessageBlock::Text {
            text: "Hello world".into(),
        }],
        ..Default::default()
    };
    let wire = format_reaction_message(ReactionEmoji::Like, "a1", "Hello world").unwrap();
    let react_msg = ChatMessage {
        id: "u1".into(),
        role: MessageRole::User,
        text: wire.clone(),
        blocks: vec![MessageBlock::Text { text: wire }],
        ..Default::default()
    };
    let plain_ack = ChatMessage {
        id: "a2".into(),
        role: MessageRole::Assistant,
        text: "You're welcome!".into(),
        blocks: vec![MessageBlock::Text {
            text: "You're welcome!".into(),
        }],
        ..Default::default()
    };

    let empty_local = HashMap::new();
    let msgs_plain = [base_msg.clone(), react_msg.clone(), plain_ack];
    let visible = project_visible_messages(&msgs_plain, &empty_local);
    assert_eq!(
        visible.len(),
        1,
        "lone assistant ack with MessageBlock::Text must be hidden"
    );
    assert_eq!(visible[0].message.id, "a1");
    assert_eq!(visible[0].reactions, vec![(ReactionEmoji::Like, 1)]);

    let tool_turn = ChatMessage {
        id: "a3".into(),
        role: MessageRole::Assistant,
        text: "Running check".into(),
        blocks: vec![
            MessageBlock::Text {
                text: "Running check".into(),
            },
            MessageBlock::ToolUse {
                call_id: "c1".into(),
                name: "Bash".into(),
                summary: "Run cargo test".into(),
                detail: "cargo test".into(),
                status: ToolStatus::Completed,
                diff: None,
                output: Some("ok".into()),
            },
        ],
        ..Default::default()
    };
    let msgs_tool = [base_msg, react_msg, tool_turn];
    let visible_with_tool = project_visible_messages(&msgs_tool, &empty_local);
    assert_eq!(
        visible_with_tool.len(),
        2,
        "assistant turn containing ToolUse after reaction must NOT be hidden"
    );
    assert_eq!(visible_with_tool[1].message.id, "a3");
}

#[test]
fn reaction_picker_arrows_numbers_and_escape_preserve_message_focus() {
    let mut state = ChatViewState::default();
    state.handle_empty_composer_nav_key("up", true, 2, false, false);
    assert_eq!(
        state.handle_empty_composer_nav_key("r", true, 2, false, false),
        MessageNavOutcome::MenuOpened(1)
    );
    state.handle_empty_composer_nav_key("left", true, 2, false, false);
    assert_eq!(
        state.handle_empty_composer_nav_key("enter", true, 2, false, false),
        MessageNavOutcome::ExecuteAction {
            message_idx: 1,
            action: MessageMenuAction::React(ReactionEmoji::Heart)
        }
    );
    for (key, emoji) in [
        ("1", ReactionEmoji::Like),
        ("2", ReactionEmoji::Dislike),
        ("3", ReactionEmoji::Heart),
    ] {
        state.handle_empty_composer_nav_key("r", true, 2, false, false);
        assert_eq!(
            state.handle_empty_composer_nav_key(key, true, 2, false, false),
            MessageNavOutcome::ExecuteAction {
                message_idx: 1,
                action: MessageMenuAction::React(emoji)
            }
        );
    }
    state.handle_empty_composer_nav_key("r", true, 2, false, false);
    assert_eq!(
        state.handle_empty_composer_nav_key("escape", true, 2, false, false),
        MessageNavOutcome::FocusMoved(Some(1))
    );
    assert!(!state.message_action_menu_open);
}

#[gpui_kit::test]
fn message_context_menu_reactions_copy_reply_quote_and_outside_dismiss(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "context-source".into(),
                role: MessageRole::Assistant,
                text: "Full context message".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        window.right_click("msg-bubble-0", cx);
        assert!(window.find("message-context-menu").visible());
        let menu = window.find("message-context-menu").bounds();
        let panel = view.read(cx).chat_state.panel_bounds;
        assert!(panel.contains(&menu.origin));
        assert!(menu.right() <= panel.right());
        assert!(menu.bottom() <= panel.bottom());
        window.click("message-react-2", cx);
        assert_eq!(
            view.read(cx).chat_state.local_reactions["context-source"],
            vec![ReactionEmoji::Heart]
        );
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        window.right_click("msg-bubble-0", cx);
        window.click("message-action-0", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            "Full context message"
        );
        assert_eq!(view.read(cx).notice.as_deref(), Some("Copied message."));
        window.right_click("msg-bubble-0", cx);
        window.click("message-action-1", cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .reply_quote
                .as_ref()
                .unwrap()
                .message_id,
            "context-source"
        );
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.right_click("msg-bubble-0", cx);
        window.click("message-action-2", cx);
        assert_eq!(
            view.read(cx).chat_state.quoted_snippets[0].full_text,
            "Full context message"
        );
        window.right_click("msg-bubble-0", cx);
        window.click("chat-top-overlay", cx);
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        view.update(cx, |v, cx| {
            v.history.messages.push(ChatMessage {
                id: "waiting-message".into(),
                role: MessageRole::User,
                text: "Waiting prompt".into(),
                ..Default::default()
            });
            v.chat_state.failed_sends.insert(
                "waiting-message".into(),
                FailedSend {
                    message_id: "waiting-message".into(),
                    text: "Waiting prompt".into(),
                    reason: "Offline".into(),
                    skipped: None,
                },
            );
            cx.notify();
        });
        window.right_click("msg-bubble-1", cx);
        let cancel_index = ChatViewState::menu_actions_for(false, true)
            .iter()
            .position(|action| *action == MessageMenuAction::CancelWaiting)
            .unwrap();
        window.click(format!("message-action-{cancel_index}"), cx);
        assert!(
            !view
                .read(cx)
                .chat_state
                .failed_sends
                .contains_key("waiting-message")
        );
        assert!(
            view.read(cx)
                .history
                .messages
                .iter()
                .all(|message| message.id != "waiting-message")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn waiting_message_edit_returns_full_text_to_composer_and_preserves_draft(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "waiting-edit".into(),
                role: MessageRole::User,
                text: "waiting bubble".into(),
                ..Default::default()
            }];
            v.chat_state.failed_sends.insert(
                "waiting-edit".into(),
                FailedSend {
                    message_id: "waiting-edit".into(),
                    text: "Full waiting prompt".into(),
                    reason: "Offline".into(),
                    skipped: None,
                },
            );
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("existing draft", window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.right_click("msg-bubble-0", cx);
        window.render_frame(cx);
        let edit_index = ChatViewState::menu_actions_for(false, true)
            .iter()
            .position(|action| *action == MessageMenuAction::EditWaiting)
            .expect("waiting messages expose Edit message");
        let edit_action = format!("message-action-{edit_index}");
        assert!(window.find(edit_action.clone()).visible());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| text.text() == "Edit message"),
            "waiting message menu shows the Edit message action"
        );
        window.click(edit_action, cx);
        assert!(
            !view
                .read(cx)
                .chat_state
                .failed_sends
                .contains_key("waiting-edit")
        );
        assert!(
            view.read(cx)
                .history
                .messages
                .iter()
                .all(|message| message.id != "waiting-edit")
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Full waiting prompt\n\nexisting draft"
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

#[gpui_kit::test]
fn keyboard_message_reply_reaction_copy_and_printable_return(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![ChatMessage {
                id: "keyboard-source".into(),
                role: MessageRole::Assistant,
                text: "Keyboard message".into(),
                ..Default::default()
            }];
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        window.press("up", cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(0));
        window.press("ctrl-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            "Keyboard message"
        );
        window.press("r", cx);
        assert!(view.read(cx).chat_state.reaction_picker_open);
        window.press("right", cx);
        window.press("enter", cx);
        assert_eq!(
            view.read(cx).chat_state.local_reactions["keyboard-source"],
            vec![ReactionEmoji::Dislike]
        );
        window.press("r", cx);
        window.press("1", cx);
        assert!(
            view.read(cx).chat_state.local_reactions["keyboard-source"]
                .contains(&ReactionEmoji::Like)
        );
        window.press("enter", cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .reply_quote
                .as_ref()
                .unwrap()
                .message_id,
            "keyboard-source"
        );
        assert!(view.read(cx).chat_state.focused_message_idx.is_none());
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.press("up", cx);
        window.press("x", cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "x"
        );
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("", window, cx))
        });
        window.press("up", cx);
        window.press("shift-r", cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "R"
        );
        assert!(!view.read(cx).chat_state.reaction_picker_open);
    })
    .unwrap();
}

#[test]
fn message_timestamp_formats_today_yesterday_and_dates() {
    use chrono::TimeZone;
    let now = chrono::Local.with_ymd_and_hms(2025, 12, 15, 9, 30, 0).unwrap();
    let at = |month: u32, day: u32, hour: u32, minute: u32, year: i32| {
        chrono::Local
            .with_ymd_and_hms(year, month, day, hour, minute, 0)
            .unwrap()
            .timestamp_millis()
    };
    assert_eq!(
        interaction::format_message_timestamp_at(at(12, 15, 8, 5, 2025), now),
        Some("Today, 08:05".to_string())
    );
    assert_eq!(
        interaction::format_message_timestamp_at(at(12, 14, 19, 39, 2025), now),
        Some("Yesterday, 19:39".to_string())
    );
    assert_eq!(
        interaction::format_message_timestamp_at(at(12, 1, 19, 39, 2025), now),
        Some("Dec 1, 19:39".to_string())
    );
    assert_eq!(
        interaction::format_message_timestamp_at(at(12, 14, 19, 39, 2024), now),
        Some("Dec 14, 2024, 19:39".to_string())
    );
    assert_eq!(interaction::format_message_timestamp_at(0, now), None);
    assert_eq!(interaction::format_message_timestamp_at(-1, now), None);
}

#[gpui_kit::test]
fn message_context_menu_shows_posted_timestamp_and_reaction_picker_hides_it(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let posted_ms = chrono::Local::now().timestamp_millis();
    let expected = interaction::format_message_timestamp(posted_ms).unwrap();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.history.messages = vec![
                ChatMessage {
                    id: "unstamped".into(),
                    role: MessageRole::Assistant,
                    text: "Unstamped message".into(),
                    timestamp_ms: None,
                    ..Default::default()
                },
                ChatMessage {
                    id: "stamped".into(),
                    role: MessageRole::Assistant,
                    text: "Stamped message".into(),
                    timestamp_ms: Some(posted_ms),
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);
        window.right_click("msg-bubble-1", cx);
        assert!(window.find("message-context-timestamp").visible());
        let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|snapshot| snapshot.text().to_string())
            .collect();
        assert!(
            texts.iter().any(|text| text == &expected),
            "missing {expected:?} in {texts:?}"
        );
        let menu = window.find("message-context-menu").bounds();
        let panel = view.read(cx).chat_state.panel_bounds;
        assert!(panel.contains(&menu.origin));
        assert!(menu.right() <= panel.right());
        assert!(menu.bottom() <= panel.bottom());
        window.click("message-action-0", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            "Stamped message"
        );
        window.right_click("msg-bubble-1", cx);
        window.click("message-action-1", cx);
        assert_eq!(
            view.read(cx)
                .chat_state
                .reply_quote
                .as_ref()
                .unwrap()
                .message_id,
            "stamped"
        );
        window.right_click("msg-bubble-1", cx);
        window.click("message-action-2", cx);
        assert_eq!(
            view.read(cx).chat_state.quoted_snippets[0].full_text,
            "Stamped message"
        );
        window.right_click("msg-bubble-0", cx);
        assert!(window.find("message-context-menu").visible());
        assert!(window.try_find("message-context-timestamp").is_none());
        window.press("escape", cx);
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(0));
        window.press("down", cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));
        window.press("r", cx);
        assert!(view.read(cx).chat_state.reaction_picker_open);
        assert!(window.find("message-context-menu").visible());
        assert!(window.try_find("message-context-timestamp").is_none());
    })
    .unwrap();
}

fn rewind_chat(agent: AgentKind) -> SessionSummary {
    SessionSummary {
        id: "rewind-chat".into(),
        agent,
        source_path: "/t/rewind.jsonl".into(),
        ..Default::default()
    }
}

#[gpui_kit::test]
fn rewind_here_is_offered_only_on_sent_messages_of_rewindable_chats(cx: &mut TestAppContext) {
    let rewind_index = ChatViewState::menu_actions_for_message(false, false, true)
        .iter()
        .position(|action| *action == MessageMenuAction::Rewind)
        .expect("a sent message offers Rewind here");
    assert!(
        !ChatViewState::menu_actions_for_message(false, true, true)
            .contains(&MessageMenuAction::Rewind),
        "a waiting message has nothing to rewind to"
    );
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    // A Shell chat renders its terminal, not message bubbles, so it has nothing to rewind.
    for agent in [
        AgentKind::Claude,
        AgentKind::Antigravity,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.connection.daemon_tx = Some(tx.clone());
                v.notice = None;
                v.selection.selected_session = Some(rewind_chat(agent));
                v.history.messages = vec![
                    ChatMessage {
                        id: "sent-1".into(),
                        role: MessageRole::User,
                        text: "First prompt".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "reply-1".into(),
                        role: MessageRole::Assistant,
                        text: "First answer".into(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "waiting-2".into(),
                        role: MessageRole::User,
                        text: "Waiting prompt".into(),
                        ..Default::default()
                    },
                ];
                v.chat_state.failed_sends.insert(
                    "waiting-2".into(),
                    FailedSend {
                        message_id: "waiting-2".into(),
                        text: "Waiting prompt".into(),
                        reason: "Offline".into(),
                        skipped: None,
                    },
                );
                cx.notify();
            });
            window.render_frame(cx);
            for bubble in ["msg-bubble-1", "msg-bubble-2"] {
                window.right_click(bubble, cx);
                window.render_frame(cx);
                assert!(window.find("message-context-menu").visible());
                assert!(
                    !gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|text| text.text() == "Rewind here"),
                    "{agent:?}: {bubble} must not offer Rewind here"
                );
                window.press("escape", cx);
            }
            window.right_click("msg-bubble-0", cx);
            window.render_frame(cx);
            assert_eq!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.text() == "Rewind here"),
                agent.supports_rewind(),
                "{agent:?}: a sent message offers Rewind here only where the harness can rewind"
            );
            if agent.supports_rewind() {
                window.click(format!("message-action-{rewind_index}"), cx);
                assert_eq!(view.read(cx).notice.as_deref(), Some("Rewinding chat…"));
                assert!(!view.read(cx).chat_state.message_action_menu_open);
            } else {
                window.press("escape", cx);
            }
        })
        .unwrap();
        let rewinds: Vec<ClientRequest> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|request| matches!(request, ClientRequest::RewindSession { .. }))
            .collect();
        if agent.supports_rewind() {
            assert_eq!(
                rewinds,
                vec![ClientRequest::RewindSession {
                    session_id: "rewind-chat".into(),
                    agent,
                    source_path: "/t/rewind.jsonl".into(),
                    message_id: "sent-1".into(),
                }]
            );
        } else {
            assert!(rewinds.is_empty(), "{agent:?}: {rewinds:?}");
        }
    }
}

#[gpui_kit::test]
fn keyboard_menu_selects_rewind_like_the_rendered_menu(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(rewind_chat(AgentKind::Codex));
            v.history.messages = vec![ChatMessage {
                id: "codex-120".into(),
                role: MessageRole::User,
                text: "Only prompt".into(),
                ..Default::default()
            }];
            cx.notify();
        });
        window.render_frame(cx);
        window.right_click("msg-bubble-0", cx);
        window.render_frame(cx);
        // Right-click opens on Reply (index 1); Up twice wraps through index 0 to Rewind here.
        window.press("up", cx);
        window.press("up", cx);
        window.render_frame(cx);
        let actions = ChatViewState::menu_actions_for_message(false, false, true);
        assert_eq!(
            view.read(cx).chat_state.message_action_index,
            actions.len() - 1
        );
        assert_eq!(actions.last(), Some(&MessageMenuAction::Rewind));
        window.press("enter", cx);
    })
    .unwrap();
    let requests: Vec<ClientRequest> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        requests.iter().any(|request| matches!(
            request,
            ClientRequest::RewindSession { message_id, agent: AgentKind::Codex, .. }
                if message_id == "codex-120"
        )),
        "{requests:?}"
    );
}

#[gpui_kit::test]
fn session_rewound_restores_the_message_and_clears_stale_local_rows(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let session = rewind_chat(AgentKind::Claude);
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(session.clone());
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&session);
            v.history.messages = vec![ChatMessage {
                id: "failed-3".into(),
                role: MessageRole::User,
                text: "Failed prompt".into(),
                ..Default::default()
            }];
            v.chat_state.failed_sends.insert(
                "failed-3".into(),
                FailedSend {
                    message_id: "failed-3".into(),
                    text: "Failed prompt".into(),
                    reason: "Offline".into(),
                    skipped: None,
                },
            );
            v.record_pending_sent_message(&host, &session, "local-4".into(), "Sent".into());
            v.chat_state.queued_prompts.insert(
                key.clone(),
                vec![QueuedTrayRow {
                    message_id: "queued-5".into(),
                    preview: "Queued".into(),
                    full_text: "Queued".into(),
                }],
            );
            // Another chat's rewind changes nothing here.
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::SessionRewound {
                    session_id: "other-chat".into(),
                    agent: AgentKind::Claude,
                    source_path: "/t/other.jsonl".into(),
                    restored_text: "Not mine".into(),
                    new_session_id: None,
                    new_source_path: None,
                },
                cx,
            );
            assert!(v.chat_state.pending_composer_restore.is_none());
            assert!(v.chat_state.queued_prompts.contains_key(&key));

            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::SessionRewound {
                    session_id: "rewind-chat".into(),
                    agent: AgentKind::Claude,
                    source_path: "/t/rewind.jsonl".into(),
                    restored_text: "Second prompt".into(),
                    new_session_id: None,
                    new_source_path: None,
                },
                cx,
            );
            assert!(!v.chat_state.queued_prompts.contains_key(&key));
            assert!(!v.history.pending_sent_messages.contains_key(&key));
            assert!(!v.chat_state.failed_sends.contains_key("failed-3"));
            assert_eq!(v.notice.as_deref(), Some("Rewound chat."));
            assert_eq!(
                v.chat_state.pending_composer_restore.as_deref(),
                Some("Second prompt")
            );
        });
        window.render_frame(cx);
        let input = view.read(cx).inputs.prompt_input.read(cx);
        assert_eq!(input.value().as_ref(), "Second prompt");
        assert!(input.focus_handle(cx).is_focused(window));
        assert!(view.read(cx).chat_state.pending_composer_restore.is_none());
    })
    .unwrap();
    let requests: Vec<ClientRequest> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        requests.iter().any(|request| matches!(
            request,
            ClientRequest::WatchSession { session_id, source_path, skip_initial_history: true, .. }
                if session_id == "rewind-chat" && source_path == "/t/rewind.jsonl"
        )),
        "the rewound chat is watched again: {requests:?}"
    );
}

#[gpui_kit::test]
fn session_rewound_follows_a_moved_transcript_and_a_new_chat_id(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.selection.selected_session = Some(rewind_chat(AgentKind::Antigravity));
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::SessionRewound {
                    session_id: "rewind-chat".into(),
                    agent: AgentKind::Antigravity,
                    source_path: "/t/rewind.jsonl".into(),
                    restored_text: "Forked prompt".into(),
                    new_session_id: None,
                    new_source_path: Some("/t/rewind-r1.jsonl".into()),
                },
                cx,
            );
            let selected = v.selection.selected_session.as_ref().unwrap();
            assert_eq!(selected.id, "rewind-chat");
            assert_eq!(selected.source_path, "/t/rewind-r1.jsonl");
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Forked prompt"
        );
    })
    .unwrap();
    let requests: Vec<ClientRequest> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    for wanted in ["watch", "read"] {
        assert!(
            requests.iter().any(|request| match request {
                ClientRequest::WatchSession { source_path, .. } => {
                    wanted == "watch" && source_path == "/t/rewind-r1.jsonl"
                }
                ClientRequest::ReadHistory { source_path, .. } => {
                    wanted == "read" && source_path == "/t/rewind-r1.jsonl"
                }
                _ => false,
            }),
            "missing {wanted} of the moved transcript: {requests:?}"
        );
    }

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                multibot_proto::ServerEvent::SessionRewound {
                    session_id: "rewind-chat".into(),
                    agent: AgentKind::Antigravity,
                    source_path: "/t/rewind-r1.jsonl".into(),
                    restored_text: "Moved prompt".into(),
                    new_session_id: Some("rewind-chat-2".into()),
                    new_source_path: Some("/t/rewind-2.jsonl".into()),
                },
                cx,
            );
            let selected = v.selection.selected_session.as_ref().unwrap();
            assert_eq!(selected.id, "rewind-chat-2");
            assert_eq!(selected.source_path, "/t/rewind-2.jsonl");
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Moved prompt"
        );
    })
    .unwrap();
}
