use super::*;

#[test]
fn structured_question_prompt_validates_limits_and_formats_single_and_multi_select() {
    let q = PromptQuestion {
        question: "Pick targets".into(),
        header: "Targets".into(),
        multi_select: true,
        options: vec![
            PromptOption {
                label: "Linux".into(),
                description: String::new(),
            },
            PromptOption {
                label: "Windows".into(),
                description: String::new(),
            },
            PromptOption {
                label: "macOS".into(),
                description: String::new(),
            },
        ],
    };
    assert!(validate_question_prompt("p1", std::slice::from_ref(&q)).is_some());
    assert!(validate_question_prompt("", std::slice::from_ref(&q)).is_none());
    assert!(validate_question_prompt("p1", &[]).is_none());
    let five_qs = vec![q.clone(); 5];
    assert!(validate_question_prompt("p1", &five_qs).is_none());

    assert_eq!(format_single_option_reply(1, "Windows"), "2: Windows");
    assert_eq!(
        format_multi_option_reply(&q, (1 << 0) | (1 << 2)).as_deref(),
        Some("1: Linux, 3: macOS")
    );
    assert_eq!(format_multi_option_reply(&q, 0), None);
}

#[test]
fn prose_option_fallback_only_matches_latest_assistant_outside_code_blocks() {
    let assistant_abc = vec![ChatMessage {
        id: "a1".into(),
        role: MessageRole::Assistant,
        text: "How should we proceed?\nA) Keep cache\nB) Rebuild index\nC) Skip".into(),
        ..Default::default()
    }];
    let opts = detect_trailing_prose_options(&assistant_abc).expect("should match A/B/C");
    assert_eq!(opts.len(), 3);
    assert_eq!(opts[0].label, "A");
    assert_eq!(opts[2].title, "Skip");

    // Older assistant message followed by user reply -> MUST return None.
    let mut with_user_after = assistant_abc.clone();
    with_user_after.push(ChatMessage {
        id: "u1".into(),
        role: MessageRole::User,
        text: "A".into(),
        ..Default::default()
    });
    assert!(detect_trailing_prose_options(&with_user_after).is_none());

    // Inside fenced code block -> MUST return None.
    let inside_code = vec![ChatMessage {
        id: "a2".into(),
        role: MessageRole::Assistant,
        text: "Example:\n```text\nA) Foo\nB) Bar\n```".into(),
        ..Default::default()
    }];
    assert!(detect_trailing_prose_options(&inside_code).is_none());

    // Numbered list WITH question cue matches; >4 items rejected.
    let numbered = vec![ChatMessage {
        id: "a3".into(),
        role: MessageRole::Assistant,
        text: "Which option do you prefer?\n1. Fast path\n2. Thorough path".into(),
        ..Default::default()
    }];
    assert_eq!(detect_trailing_prose_options(&numbered).unwrap().len(), 2);

    let five_items = vec![ChatMessage {
        id: "a4".into(),
        role: MessageRole::Assistant,
        text: "Pick:\nA) 1\nB) 2\nC) 3\nD) 4\nE) 5".into(),
        ..Default::default()
    }];
    assert!(detect_trailing_prose_options(&five_items).is_none());
}

#[test]
fn prose_options_reject_question_lists_and_generic_colon_headings() {
    fn assistant_tail(text: &str) -> Vec<ChatMessage> {
        vec![ChatMessage {
            id: "a-tail".into(),
            role: MessageRole::Assistant,
            text: text.into(),
            ..Default::default()
        }]
    }

    // Exact user repro (MBRU-443): two numbered questions under a decisions heading.
    let decisions = "Two decisions for you:\n\n1. Should a test that passes all four rules be called \"ship\" by the code alone, with no say from Opus?\n2. Which orders bar should the ship rule use: at least 20% more and 5 more orders, or at least 30% more and 8 more?";
    assert!(
        detect_trailing_prose_options(&assistant_tail(decisions)).is_none(),
        "numbered questions must never become clickable option buttons"
    );

    // A lettered list of questions is not a picker either.
    assert!(
        detect_trailing_prose_options(&assistant_tail(
            "A) Should we ship today?\nB) Which branch?"
        ))
        .is_none()
    );

    // Question marks wrapped in quotes or bold still count as questions.
    assert!(
        detect_trailing_prose_options(&assistant_tail(
            "Which way?\n1. \"Should we keep it?\"\n2. **Or drop it?**"
        ))
        .is_none()
    );

    // Generic colon headings introducing statements are not pickers.
    for heading in [
        "Next steps:\n1. Run CI\n2. Merge PR",
        "What changed:\n1. Fixed cache\n2. Added tests",
        "Two decisions for you:\n1. Ship rule ownership\n2. Orders threshold",
    ] {
        assert!(
            detect_trailing_prose_options(&assistant_tail(heading)).is_none(),
            "colon heading {heading:?} must not render option buttons"
        );
    }

    // An explicit choice cue with real answer options still renders.
    let choose = detect_trailing_prose_options(&assistant_tail(
        "Choose an option:\n1. Fast path\n2. Thorough path",
    ))
    .expect("explicit choice cue with answers must still match");
    assert_eq!(choose.len(), 2);
    assert_eq!(
        (choose[0].label.as_str(), choose[0].title.as_str()),
        ("1", "Fast path")
    );
    assert_eq!(
        (choose[1].label.as_str(), choose[1].title.as_str()),
        ("2", "Thorough path")
    );
    assert_eq!(
        detect_trailing_prose_options(&assistant_tail(
            "Pick one:\n1. Keep cache\n2. Rebuild index"
        ))
        .map(|opts| opts.len()),
        Some(2)
    );
}

#[test]
fn numbered_lists_need_a_real_choice_cue_above_them() {
    fn detect(text: &str) -> Option<Vec<ProseOption>> {
        detect_trailing_prose_options(&[ChatMessage {
            id: "a-cue".into(),
            role: MessageRole::Assistant,
            text: text.to_string(),
            ..Default::default()
        }])
    }

    // A bare colon heading with no pick word is not a choice cue.
    for heading in ["Two questions:", "Open items:", "Summary:"] {
        assert!(
            detect(&format!("{heading}\n1. Linux\n2. Windows")).is_none(),
            "heading {heading:?} must not render option buttons"
        );
    }

    // Explicit pick words do count as a choice cue.
    for heading in ["Select one:", "Would you like to:", "Do you want to:"] {
        assert_eq!(
            detect(&format!("{heading}\n1. Linux\n2. Windows")).map(|opts| opts.len()),
            Some(2),
            "heading {heading:?} must still render option buttons"
        );
    }
}

#[gpui_kit::test]
fn interactive_option_cards_and_copy_latest_code(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-opt".into(),
                agent: AgentKind::Claude,
                title: "Options Test".into(),
                ..Default::default()
            });
            v.history.messages = vec![ChatMessage {
                id: "a-opt".into(),
                role: MessageRole::Assistant,
                text: "Pick an option".into(),
                blocks: vec![
                    MessageBlock::Text {
                        text: "```rust\nlet x = 7;\n```".into(),
                    },
                    MessageBlock::QuestionPrompt {
                        prompt_id: "prompt-42".into(),
                        provider: "claude".into(),
                        questions: vec![PromptQuestion {
                            question: "Choose mode".into(),
                            header: "Mode".into(),
                            multi_select: false,
                            options: vec![
                                PromptOption {
                                    label: "Fast".into(),
                                    description: "Quick run".into(),
                                },
                                PromptOption {
                                    label: "Deep".into(),
                                    description: "Full check".into(),
                                },
                            ],
                        }],
                    },
                ],
                ..Default::default()
            }];
            cx.notify();
        });

        window.render_frame(cx);
        assert!(window.try_find("opt-card-0-0").is_some());
        assert!(window.try_find("opt-other-0").is_some());

        // Copy latest code block strips fences
        let copied = view.update(cx, |v, cx| v.copy_latest_code_block(cx));
        assert!(copied);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("let x = 7;")
        );

        // Double-click message bubble padding without drag toggles 👍 reaction
        // (must NOT trigger option card inside bubble).
        window.click_with_options(
            "msg-bubble-0",
            gpui_kit::test::ClickOptions::new()
                .with_count(2)
                .with_offset(gpui_kit::point(px(10.0), px(10.0))),
            cx,
        );
        window.render_frame(cx);
        let has_like = view
            .read(cx)
            .chat_state
            .local_reactions
            .get("a-opt")
            .is_some_and(|r| r.contains(&ReactionEmoji::Like));
        assert!(has_like);
        assert!(
            !view
                .read(cx)
                .chat_state
                .answered_prompts
                .contains("prompt-42"),
            "double-clicking bubble padding must not answer option prompt"
        );

        // Clicking single-select option marks prompt answered
        window.click("opt-card-0-0", cx);
        window.render_frame(cx);
        let answered = view
            .read(cx)
            .chat_state
            .answered_prompts
            .contains("prompt-42");
        assert!(answered);
    })
    .unwrap();
}

#[gpui_kit::test]
fn multiple_question_prompts_have_unique_ids_and_multi_question_stays_interactive(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "sess-multi-q".into(),
                agent: AgentKind::Claude,
                title: "Multi Question Test".into(),
                ..Default::default()
            });
            v.history.messages = vec![
                // Historical QuestionPrompt message
                ChatMessage {
                    id: "a-old".into(),
                    role: MessageRole::Assistant,
                    text: "Old question".into(),
                    blocks: vec![MessageBlock::QuestionPrompt {
                        prompt_id: "prompt-old".into(),
                        provider: "claude".into(),
                        questions: vec![PromptQuestion {
                            question: "Old Q".into(),
                            header: "Old".into(),
                            multi_select: false,
                            options: vec![
                                PromptOption {
                                    label: "Old A".into(),
                                    description: "".into(),
                                },
                                PromptOption {
                                    label: "Old B".into(),
                                    description: "".into(),
                                },
                            ],
                        }],
                    }],
                    ..Default::default()
                },
                // Latest multi-question QuestionPrompt message (Q0 and Q1)
                ChatMessage {
                    id: "a-new".into(),
                    role: MessageRole::Assistant,
                    text: "Two questions".into(),
                    blocks: vec![MessageBlock::QuestionPrompt {
                        prompt_id: "prompt-new".into(),
                        provider: "claude".into(),
                        questions: vec![
                            PromptQuestion {
                                question: "Question 1".into(),
                                header: "Q1".into(),
                                multi_select: false,
                                options: vec![
                                    PromptOption {
                                        label: "Alpha".into(),
                                        description: "".into(),
                                    },
                                    PromptOption {
                                        label: "Beta".into(),
                                        description: "".into(),
                                    },
                                ],
                            },
                            PromptQuestion {
                                question: "Question 2".into(),
                                header: "Q2".into(),
                                multi_select: false,
                                options: vec![
                                    PromptOption {
                                        label: "Gamma".into(),
                                        description: "".into(),
                                    },
                                    PromptOption {
                                        label: "Delta".into(),
                                        description: "".into(),
                                    },
                                ],
                            },
                        ],
                    }],
                    ..Default::default()
                },
            ];
            cx.notify();
        });

        window.render_frame(cx);
        // Zero ambiguous ElementId: historical uses opt-card-hist-0-0-0-0, latest uses opt-card-0-0
        assert!(window.try_find("opt-card-hist-0-0-0-0").is_some());
        assert!(window.try_find("opt-card-0-0").is_some());
        assert!(window.try_find("opt-other-0").is_some());
        assert!(window.try_find("opt-card-1-0").is_some());
        assert!(window.try_find("opt-other-1").is_some());

        // Answering Q0 locks ONLY Q0; Q1 remains interactive!
        window.click("opt-card-0-0", cx);
        window.render_frame(cx);
        assert!(
            !view
                .read(cx)
                .chat_state
                .answered_prompts
                .contains("prompt-new"),
            "prompt-new must not be fully answered until Q1 is answered"
        );
        assert!(window.try_find("opt-other-0").is_none());
        assert!(window.try_find("opt-other-1").is_some());
        assert!(window.try_find("opt-card-1-0").is_some());

        // Answering Q1 completes prompt-new
        window.click("opt-card-1-0", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .chat_state
                .answered_prompts
                .contains("prompt-new")
        );
        assert!(window.try_find("opt-other-1").is_none());
    })
    .unwrap();
}
