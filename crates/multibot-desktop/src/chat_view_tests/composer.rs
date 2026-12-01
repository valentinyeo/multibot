use super::*;

#[test]
fn empty_composer_nav_state_machine_up_down_enter_delete_esc() {
    let mut st = ChatViewState::default();
    // Non-empty composer ignores Up
    assert_eq!(
        st.handle_empty_composer_nav_key("up", false, 3, false, false),
        MessageNavOutcome::Ignored
    );
    // Empty composer Up focuses newest (index 2)
    assert_eq!(
        st.handle_empty_composer_nav_key("up", true, 3, false, false),
        MessageNavOutcome::FocusMoved(Some(2))
    );
    // Enter replies directly; r opens the reaction picker.
    assert_eq!(
        st.handle_empty_composer_nav_key("enter", true, 3, false, false),
        MessageNavOutcome::ExecuteAction {
            message_idx: 2,
            action: MessageMenuAction::Reply
        }
    );
    assert_eq!(
        st.handle_empty_composer_nav_key("r", true, 3, false, false),
        MessageNavOutcome::MenuOpened(2)
    );
    assert_eq!(
        st.handle_empty_composer_nav_key("enter", true, 3, true, false),
        MessageNavOutcome::ExecuteAction {
            message_idx: 2,
            action: MessageMenuAction::React(ReactionEmoji::Like)
        }
    );
    // Delete on non-waiting ignored; on waiting cancels
    assert_eq!(
        st.handle_empty_composer_nav_key("delete", true, 3, false, false),
        MessageNavOutcome::Ignored
    );
    assert_eq!(
        st.handle_empty_composer_nav_key("delete", true, 3, false, true),
        MessageNavOutcome::CancelWaiting(2)
    );
    // Down from newest returns to composer
    assert_eq!(
        st.handle_empty_composer_nav_key("down", true, 3, false, false),
        MessageNavOutcome::ReturnedToComposer
    );
    // Esc dismisses quote banner when unfocused
    st.reply_quote = Some(ReplyQuote {
        message_id: "m1".into(),
        preview: "hi".into(),
        full_text: "hi".into(),
    });
    assert_eq!(
        st.handle_empty_composer_nav_key("escape", true, 3, false, false),
        MessageNavOutcome::DismissedQuote
    );
}

#[test]
fn single_space_caret_insertion_handles_edges_selection_and_unicode() {
    let r1 = plan_image_insert("", 0, 0, "shot.png").unwrap();
    assert_eq!((r1.text.as_str(), r1.caret_byte), ("shot.png ", 9));

    let r2 = plan_image_insert("look   here", 4, 4, "shot.png  ").unwrap();
    assert_eq!(
        (r2.text.as_str(), r2.caret_byte),
        ("look shot.png here", 14)
    );

    // Reversed selection
    let r3 = plan_image_insert("look old here", 8, 5, "shot.png").unwrap();
    assert_eq!(
        (r3.text.as_str(), r3.caret_byte),
        ("look shot.png here", 14)
    );

    // Preserves \r\n after caret
    let r4 = plan_image_insert("\r\nnext", 0, 0, "shot.png").unwrap();
    assert_eq!((r4.text.as_str(), r4.caret_byte), ("shot.png \r\nnext", 9));

    // Blank ref rejected
    assert!(plan_image_insert("hi", 2, 2, "   ").is_none());
}

#[gpui_kit::test]
fn sending_prompt_adds_target_session_to_frequent(cx: &mut TestAppContext) {
    use multibot_core::workspaces::{ALL_WORKSPACES_ID, SessionInput, WorkspaceView};
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let session = SessionSummary {
                id: "frequent-prompt".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            };
            let key = canonical_session_key("target-host", session.agent, &session.id);
            v.dispatch_text_prompt_for_session(
                "target-host",
                session.clone(),
                "Hello".into(),
                None,
                false,
                cx,
            );
            let inputs = [SessionInput {
                key: key.clone(),
                host: "target-host",
                summary: &session,
            }];
            let layout = v
                .sidebar_state
                .workspace_store
                .compute_sidebar_layout_with_options(
                    ALL_WORKSPACES_ID,
                    WorkspaceView::Frequent,
                    &inputs,
                    false,
                    None,
                    now_unix_ms(),
                );
            assert_eq!(layout.flat_display_order, vec![key.clone()]);
            assert!(
                v.sidebar_state.workspace_store.session_meta[&key]
                    .last_input_ms
                    .is_some()
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn dictation_reference_controls_toggle_and_render(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "voice-ui".into(),
                ..Default::default()
            });
            v.settings.voice.api_key = "invalid key".into();
            cx.notify();
        });
        window.render_frame(cx);
        let mic = window.find("composer-voice").bounds();
        let send = window.find("send-prompt").bounds();
        assert_eq!(mic.size, gpui_kit::size(px(32.0), px(32.0)));
        assert_eq!(send.size, gpui_kit::size(px(32.0), px(32.0)));
        assert_eq!(window.find("send-prompt").label(), Some("Send"));
        for (bounds, color) in [(mic, 0x262626), (send, 0x262626)] {
            assert!(
                window.painted_quads().into_iter().any(|q| {
                    q.bounds == bounds.scale(window.scale_factor())
                        && q.background == gpui_kit::Background::from(rgb(color))
                        && q.corner_radii.top_left >= q.bounds.size.height / 2.0
                }),
                "painted circular control in the reference color"
            );
        }
        assert!(window.try_find("dictation-status").is_none());
        window.click("composer-voice", cx);
        assert!(view.read(cx).notice.is_some());
        window.render_frame(cx);
        assert!(window.find("dictation-status").visible());
        assert_eq!(
            window.find("dictation-status").bounds().size.height,
            px(32.0)
        );
        assert_eq!(window.find("composer-voice").bounds().size, mic.size);
        window.hover("send-prompt", cx);
        view.update(cx, |v, cx| {
            v.begin_listening(window, cx);
            v.voice.started_at = Some(Instant::now() - std::time::Duration::from_secs(5));
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find_all("composer-voice").len(), 1);
        assert_eq!(
            window.find("composer-voice").label(),
            Some("Stop dictation")
        );
        let pill = window.find("composer-voice").bounds();
        assert_eq!(pill.size.height, px(32.0));
        assert!(pill.size.width > px(70.0));
        assert!(window.painted_quads().into_iter().any(|q| {
            q.bounds == pill.scale(window.scale_factor())
                && q.background == gpui_kit::Background::from(rgb(0x282828))
                && q.corner_radii.top_left >= q.bounds.size.height / 2.0
        }));
        assert_eq!(
            window.find("dictation-stop").bounds().size,
            gpui_kit::size(px(10.0), px(10.0))
        );
        assert!(window.find("dictation-waveform").visible());
        for i in 0..multibot_core::voice::WAVEFORM_BARS {
            let bar = window.find(SharedString::from(format!("dictation-wave-{i}")));
            assert_eq!(bar.bounds().size, gpui_kit::size(px(2.5), px(2.5)));
        }
        let text: String = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|text| {
                text.path()
                    .contains(&gpui_kit::ElementId::from("dictation-timer"))
            })
            .map(|text| text.text().to_string())
            .collect();
        assert_eq!(text, "0:05");
        view.update(cx, |v, cx| {
            assert!(v.voice.push_level(0.85));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("dictation-wave-4").bounds().size.height > px(10.0));
        for i in 0..4 {
            assert_eq!(
                window
                    .find(SharedString::from(format!("dictation-wave-{i}")))
                    .bounds()
                    .size
                    .height,
                px(2.5)
            );
        }
        for target in ["dictation-stop", "composer-voice"] {
            window.click(target, cx);
            assert_eq!(
                view.read(cx).voice.phase,
                multibot_core::voice::DictationPhase::Finishing
            );
            assert_eq!(view.read(cx).voice.levels, [0.0; 5]);
            window.render_frame(cx);
            let finishing = window.find("composer-voice").bounds();
            assert_eq!(finishing.size, mic.size);
            assert!(window.painted_quads().into_iter().any(|q| {
                q.bounds == finishing.scale(window.scale_factor())
                    && q.background == gpui_kit::Background::from(rgb(0x262626))
                    && q.corner_radii.top_left >= q.bounds.size.height / 2.0
            }));
            assert!(window.try_find("dictation-stop").is_none());
            assert!(window.try_find("dictation-waveform").is_none());
            assert!(window.try_find("dictation-status").is_none());
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .into_iter()
                    .all(|text| !text.text().contains("Transcribing"))
            );
            window.hover("send-prompt", cx);
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(
                view.read(cx).voice.phase,
                multibot_core::voice::DictationPhase::Off
            );
            assert!(window.try_find("dictation-status").is_none());
            let restored = window.find("composer-voice").bounds();
            assert_eq!(restored.size, mic.size);
            assert!(window.painted_quads().into_iter().any(|q| {
                q.bounds == restored.scale(window.scale_factor())
                    && q.background == gpui_kit::Background::from(rgb(0x262626))
                    && q.corner_radii.top_left >= q.bounds.size.height / 2.0
            }));
            if target == "dictation-stop" {
                view.update(cx, |v, cx| {
                    v.begin_listening(window, cx);
                    cx.notify();
                });
                window.render_frame(cx);
            }
        }
        view.update(cx, |v, cx| {
            v.selection.selected_session.as_mut().unwrap().working = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("send-prompt").label(), Some("Queue"));
        assert!(window.find("stop-agent").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pasted_and_dictated_text_follow_bottom_but_reading_history_does_not(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    for paste in [true, false] {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.selection.selected_session = Some(SessionSummary {
                    id: "paste-scroll".into(),
                    ..Default::default()
                });
                v.history.messages = chat_scroll_messages();
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            window.render_frame(cx);
            view.update(cx, |v, cx| {
                v.chat_state
                    .scroll_handle
                    .set_offset(gpui_kit::point(px(0.0), px(-100.0)));
                v.chat_state.scroll.sync_position(200.0);
                v.chat_state.scroll.appended(2);
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("chat-jump-to-bottom-btn").is_some());
            if paste {
                cx.write_to_clipboard(ClipboardItem::new_string("Pasted text".into()));
                window.press("ctrl-v", cx);
            } else {
                view.update(cx, |v, cx| {
                    v.inputs.prompt_input.update(cx, |input, cx| {
                        input.replace_all("Dictated text", window, cx)
                    })
                });
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let scroll = view.read(cx).chat_state.scroll_handle.clone();
            assert_eq!(scroll.offset().y, -scroll.max_offset().y);
            assert!(window.try_find("chat-jump-to-bottom-btn").is_none());
            assert!(
                !view
                    .read(cx)
                    .inputs
                    .prompt_input
                    .read(cx)
                    .value()
                    .is_empty()
            );
            view.update(cx, |v, cx| {
                scroll.set_offset(gpui_kit::point(px(0.0), px(-100.0)));
                v.chat_state.scroll.sync_position(200.0);
                v.chat_state.scroll.appended(1);
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(scroll.offset().y, px(-100.0));
            assert!(window.find("chat-jump-to-bottom-btn").visible());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn composer_entry_and_send_follow_bottom_without_new_message_pill(cx: &mut TestAppContext) {
    use multibot_proto::ServerEvent;
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "entry-scroll".into(),
                ..Default::default()
            });
            v.history.messages = chat_scroll_messages();
            cx.notify();
        });
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        view.update(cx, |v, cx| {
            scroll.set_offset(gpui_kit::point(px(0.0), px(-100.0)));
            v.chat_state.scroll.sync_position(200.0);
            v.chat_state.scroll.appended(2);
            v.chat_state.scroll.unread_divider_msg_idx = Some(10);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-jump-to-bottom-btn").is_some());
        window.input("Hello", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let scroll = view.read(cx).chat_state.scroll_handle.clone();
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(window.try_find("chat-jump-to-bottom-btn").is_none());
        assert!(window.try_find("chat-unread-divider").is_none());

        // Even a populated draft can be sent after deliberately scrolling back up.
        view.update(cx, |v, cx| {
            scroll.set_offset(gpui_kit::point(px(0.0), px(-100.0)));
            v.chat_state.scroll.sync_position(200.0);
            v.chat_state.scroll.appended(2);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("send-prompt", cx);
        window.render_frame(cx);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(window.try_find("chat-jump-to-bottom-btn").is_none());
        for text in [
            "Streaming reply".to_string(),
            "Long streaming reply. ".repeat(400),
        ] {
            view.update(cx, |v, cx| {
                v.handle_daemon_server_event(
                    ServerEvent::HistoryAppend {
                        session_id: "entry-scroll".into(),
                        messages: vec![ChatMessage {
                            id: "stream".into(),
                            role: MessageRole::Assistant,
                            text,
                            ..Default::default()
                        }],
                        latest_offset: None,
                        working: Some(true),
                        todos: vec![],
                        probe_sha256: None,
                    },
                    cx,
                )
            });
            window.render_frame(cx);
            assert_eq!(scroll.offset().y, -scroll.max_offset().y);
            assert!(window.try_find("chat-jump-to-bottom-btn").is_none());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn session_drafts_survive_rapid_switches_clear_and_same_ids_on_other_hosts(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_chat_window(cx);
    let session = SessionSummary {
        id: "same-id".into(),
        ..Default::default()
    };
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.select_session_on_host("host-a".into(), session.clone(), cx)
        });
        window.render_frame(cx);
        window.input("Host A draft", cx);
        view.update(cx, |v, cx| {
            v.select_session_on_host("host-b".into(), session.clone(), cx);
            v.select_session_on_host("host-a".into(), session.clone(), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Host A draft"
        );
        view.update(cx, |v, cx| {
            v.clear_active_session_view(cx);
            v.select_session_on_host("host-b".into(), session.clone(), cx);
        });
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .inputs
                .prompt_input
                .read(cx)
                .value()
                .is_empty()
        );
        window.input("Host B draft", cx);
        view.update(cx, |v, cx| {
            v.select_session_on_host("host-b".into(), session.clone(), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Host B draft"
        );
        view.update(cx, |v, cx| {
            v.select_session_on_host("host-a".into(), session.clone(), cx)
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "Host A draft"
        );
    })
    .unwrap();
}
