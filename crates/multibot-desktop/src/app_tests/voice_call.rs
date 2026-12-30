use super::*;
use crate::voice_audio::CallAudioEvent;
use crate::voice_call::SpeechStream;
use multibot_core::voice::VoiceTurnPace;
use multibot_core::voice_call::{VoiceCallPhase, VoiceTurnRole};

fn drain_requests(rx: &mut mpsc::UnboundedReceiver<ClientRequest>) -> Vec<ClientRequest> {
    let mut requests = Vec::new();
    while let Ok(request) = rx.try_recv() {
        requests.push(request);
    }
    requests
}

fn voice_turn_request(requests: &[ClientRequest]) -> Option<(String, String, String)> {
    requests.iter().find_map(|request| match request {
        ClientRequest::VoiceTurn {
            request_id,
            target_session_id,
            prompt,
            ..
        } => Some((
            request_id.clone(),
            target_session_id.clone(),
            prompt.clone(),
        )),
        _ => None,
    })
}

/// The `cwd`, `model`, and `effort` of the voice turn in `requests`.
fn voice_turn_options(requests: &[ClientRequest]) -> [Option<&str>; 3] {
    requests
        .iter()
        .find_map(|request| match request {
            ClientRequest::VoiceTurn {
                cwd, model, effort, ..
            } => Some([cwd.as_deref(), model.as_deref(), effort.as_deref()]),
            _ => None,
        })
        .expect("voice turn sent")
}

fn reply(request_id: &str, text: &str) -> UiBridgeEvent {
    UiBridgeEvent::Server(ServerEvent::VoiceTurnReply {
        request_id: request_id.into(),
        reply: text.into(),
        error: None,
    })
}

struct CallFixture {
    alpha: SessionSummary,
    beta: SessionSummary,
    gamma: SessionSummary,
    rx: mpsc::UnboundedReceiver<ClientRequest>,
}

fn start_call_with_sessions(view: &Entity<MultibotView>, cx: &mut App) -> CallFixture {
    let (tx, rx) = mpsc::unbounded_channel();
    let alpha = make_session("call-alpha", AgentKind::Claude, "Alpha", false);
    let beta = make_session("call-beta", AgentKind::Codex, "Beta", false);
    let gamma = make_session("call-gamma", AgentKind::Claude, "Gamma", false);
    view.update(cx, |v, cx| {
        v.connection.daemon_tx = Some(tx);
        v.connection.sessions = vec![alpha.clone(), beta.clone(), gamma.clone()];
        v.select_session(alpha.clone(), cx);
        v.open_voice_call("local".into(), &alpha, cx);
    });
    CallFixture {
        alpha,
        beta,
        gamma,
        rx,
    }
}

#[gpui_kit::test]
fn starting_a_call_mounts_the_pill_and_hanging_up_clears_everything(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("voice-call-pill").is_none());
        assert!(window.try_find("header-voice-call").is_none());

        let fixture = start_call_with_sessions(&view, cx);
        window.render_frame(cx);
        assert!(window.find("voice-call-pill").visible());
        assert!(window.try_find("header-voice-call").is_none());
        for i in 0..8 {
            assert!(window.try_find(format!("voice-call-dot-{i}")).is_some());
        }
        view.update(cx, |v, cx| {
            assert_eq!(v.voice_call.phase, VoiceCallPhase::Listening);
            assert_eq!(
                v.voice_call.target_session_id.as_deref(),
                Some("call-alpha")
            );
            assert_eq!(v.voice_call.target_session_title, fixture.alpha.title);
            assert!(v.voice_call.push_level(0.8));
            cx.notify();
        });
        window.render_frame(cx);

        window.click("voice-call-hangup-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("voice-call-pill").is_none());
        let call = &view.read(cx).voice_call;
        assert_eq!(call.phase, VoiceCallPhase::Off);
        assert!(call.levels.iter().all(|&level| level == 0.0));
        assert!(call.pending_request_id.is_none());
        assert!(!call.drawer_open);
    })
    .unwrap();
}

#[gpui_kit::test]
fn shortcut_and_palette_report_a_missing_key_without_a_pill(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let session = make_session("call-key", AgentKind::Claude, "Key check", false);
        view.update(cx, |v, cx| {
            // An invalid manual key keeps this independent of host credentials and audio.
            v.settings.voice.api_key = "invalid key".into();
            v.connection.sessions = vec![session.clone()];
            v.select_session(session.clone(), cx);
            v.apply_pending_draft(window, cx);
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
        });
        window.render_frame(cx);
        window.press("alt-shift-v", cx);
        window.render_frame(cx);
        assert!(view.read(cx).notice.as_deref().unwrap().contains("API key"));
        assert!(window.try_find("voice-call-pill").is_none());
        assert!(window.try_find("header-voice-call").is_none());

        let catalog = view.read(cx).build_palette_command_catalog(now_unix_ms());
        let command = catalog
            .iter()
            .find(|c| c.label == "Start / End Voice Call")
            .expect("palette lists the voice call");
        assert_eq!(command.chord, "Alt+Shift+V");
    })
    .unwrap();
}

#[gpui_kit::test]
fn drawer_mute_and_settings_controls_work_from_the_pill(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        view.update(cx, |v, _| {
            v.update_ui.settings_path_override = Some(path.clone());
        });
        window.render_frame(cx);

        window.click("voice-call-drawer-btn", cx);
        window.render_frame(cx);
        assert!(window.find("voice-call-drawer").visible());
        assert!(window.find("voice-call-empty").visible());

        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("Tell Beta to run the tests", cx)
        });
        let (request_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                reply(
                    &request_id,
                    "Sending that to Beta now.\nACTION: SEND_TO_SESSION call-beta | run the tests",
                ),
                cx,
            )
        });
        window.render_frame(cx);
        assert!(window.try_find("voice-call-empty").is_none());
        for i in 0..3 {
            assert!(window.find(format!("voice-call-turn-{i}")).visible());
        }
        let roles: Vec<_> = view
            .read(cx)
            .voice_call
            .turns
            .iter()
            .map(|turn| turn.role)
            .collect();
        assert_eq!(
            roles,
            [
                VoiceTurnRole::User,
                VoiceTurnRole::Agent,
                VoiceTurnRole::System
            ]
        );
        assert!(window.find("voice-call-summary-btn").visible());

        window.click("voice-call-drawer-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("voice-call-drawer").is_none());

        window.click("voice-call-mute-btn", cx);
        window.render_frame(cx);
        assert!(view.read(cx).voice_call.muted);
        window.click("voice-call-mute-btn", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).voice_call.muted);

        window.click("voice-call-settings-btn", cx);
        window.render_frame(cx);
        assert!(window.find("voice-call-settings").visible());
        assert_eq!(
            view.read(cx).settings.voice.speed,
            multibot_core::voice::VoiceSpeed::S100
        );
        window.click("voice-call-speed-btn", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).settings.voice.speed,
            multibot_core::voice::VoiceSpeed::S125
        );
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["voice"]["speed"], "s125");

        assert_eq!(
            view.read(cx).settings.voice.turn_pace,
            VoiceTurnPace::Balanced
        );
        for (pace, saved_name) in [
            (VoiceTurnPace::Patient, "patient"),
            (VoiceTurnPace::Snappy, "snappy"),
            (VoiceTurnPace::Balanced, "balanced"),
        ] {
            window.click("voice-call-pace-btn", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).settings.voice.turn_pace, pace);
            let saved: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(saved["voice"]["turn_pace"], saved_name);
        }

        view.update(cx, |v, cx| v.select_session(fixture.gamma.clone(), cx));
        window.render_frame(cx);
        window.click("voice-call-follow-btn", cx);
        window.render_frame(cx);
        let call = &view.read(cx).voice_call;
        assert_eq!(call.target_session_id.as_deref(), Some("call-gamma"));
        assert!(!call.settings_open);
    })
    .unwrap();
}

#[gpui_kit::test]
fn voice_turns_carry_the_project_folder_and_the_chosen_voice_brain(cx: &mut TestAppContext) {
    use multibot_core::voice::VoiceAgentModel;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        view.update(cx, |v, cx| {
            v.update_ui.settings_path_override = Some(path.clone());
            v.handle_voice_call_utterance("What does the README say", cx);
        });
        assert_eq!(
            voice_turn_options(&drain_requests(&mut fixture.rx)),
            [Some("/srv/app"), Some("opus"), Some("medium")]
        );

        window.render_frame(cx);
        window.click("voice-call-settings-btn", cx);
        window.render_frame(cx);
        window.click("voice-call-model-btn", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).settings.voice.agent_model,
            VoiceAgentModel::SonnetLow
        );
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["voice"]["agent_model"], "sonnet_low");

        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("And what does the changelog say", cx)
        });
        assert_eq!(
            voice_turn_options(&drain_requests(&mut fixture.rx)),
            [Some("/srv/app"), Some("sonnet"), Some("low")]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_sessions_keeps_the_live_call_unlike_dictation(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let fixture = start_call_with_sessions(&view, cx);
        view.update(cx, |v, cx| {
            v.voice_call.drawer_open = true;
            v.voice.phase.start();
            v.select_session(fixture.beta.clone(), cx);
        });
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.voice.phase, multibot_core::voice::DictationPhase::Off);
        assert_eq!(v.voice_call.phase, VoiceCallPhase::Listening);
        assert_eq!(
            v.voice_call.target_session_id.as_deref(),
            Some("call-alpha")
        );
        assert_eq!(v.voice_call.target_session_title, "Alpha");
        assert!(window.find("voice-call-pill").visible());
        assert!(window.find("voice-call-drawer").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn voice_turn_replies_send_to_sessions_and_switch_the_call_target(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);

        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("Tell Beta to run the tests", cx)
        });
        let (request_id, target, prompt) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        assert_eq!(target, "call-alpha");
        assert!(prompt.contains("call-beta"));
        assert!(prompt.contains("Tell Beta to run the tests"));
        assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Thinking);

        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                reply(
                    &request_id,
                    "Sending that to Beta now.\nACTION: SEND_TO_SESSION call-beta | run the tests",
                ),
                cx,
            )
        });
        let sent = drain_requests(&mut fixture.rx);
        assert!(sent.iter().any(|request| matches!(
            request,
            ClientRequest::SendPrompt { session_id, text, .. }
                if session_id == "call-beta" && text == "run the tests"
        )));
        {
            let call = &view.read(cx).voice_call;
            assert_eq!(call.phase, VoiceCallPhase::Listening);
            assert_eq!(call.turns[1].text, "Sending that to Beta now.");
            assert_eq!(call.turns[2].text, "Sent to Beta");
            assert_eq!(call.last_spoken, "Sending that to Beta now.");
        }

        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("Switch the call over to Gamma", cx)
        });
        let (request_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                reply(
                    &request_id,
                    "Switching to Gamma.\nACTION: SWITCH_SESSION call-gamma",
                ),
                cx,
            )
        });
        {
            let call = &view.read(cx).voice_call;
            assert_eq!(call.target_session_id.as_deref(), Some("call-gamma"));
            assert_eq!(call.target_session_title, "Gamma");
            assert_eq!(call.turns.last().unwrap().text, "Switched call to Gamma");
        }

        view.update(cx, |v, cx| {
            v.voice_call.drawer_open = true;
            v.handle_voice_call_utterance("What is Gamma working on?", cx);
        });
        let (_, target, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        assert_eq!(target, "call-gamma");
        window.render_frame(cx);
        assert!(window.find("voice-call-drawer").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn stale_errors_and_echoes_never_change_the_call(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);

        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("What is Alpha doing right now", cx)
        });
        let (stale_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        view.update(cx, |v, cx| v.handle_voice_call_barge_in(cx));
        assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Listening);
        assert!(view.read(cx).voice_call.pending_request_id.is_none());
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                reply(
                    &stale_id,
                    "Too late.\nACTION: SEND_TO_SESSION call-beta | do not send",
                ),
                cx,
            )
        });
        assert_eq!(view.read(cx).voice_call.turns.len(), 1);
        assert!(
            !drain_requests(&mut fixture.rx)
                .iter()
                .any(|request| matches!(request, ClientRequest::SendPrompt { .. }))
        );

        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("Is Beta still busy with that?", cx)
        });
        let (failing_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                UiBridgeEvent::Server(ServerEvent::VoiceTurnReply {
                    request_id: failing_id,
                    reply: String::new(),
                    error: Some("harness unavailable".into()),
                }),
                cx,
            )
        });
        {
            let call = &view.read(cx).voice_call;
            assert_eq!(call.phase, VoiceCallPhase::Listening);
            let last = call.turns.last().unwrap();
            assert_eq!(last.role, VoiceTurnRole::System);
            assert!(last.text.contains("harness unavailable"));
        }

        let turns_before = view.read(cx).voice_call.turns.len();
        view.update(cx, |v, cx| {
            v.voice_call.last_spoken = "Beta is still running the full test suite".into();
            v.handle_voice_call_utterance("beta is still running the full test suite", cx);
        });
        assert_eq!(view.read(cx).voice_call.turns.len(), turns_before);
        assert!(voice_turn_request(&drain_requests(&mut fixture.rx)).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn long_system_notice_stays_within_drawer_bounds(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let _fixture = start_call_with_sessions(&view, cx);
        let notice = "Voice turn agent exited with exit status 1: the harness refused \
                      this call because --tools consumed the prompt as a second tool name \
                      and then stopped with no reply.";
        assert!(
            notice.chars().count() > 150,
            "notice must be long enough to clip"
        );
        view.update(cx, |v, cx| {
            v.voice_call.drawer_open = true;
            v.voice_call.turns.push(multibot_core::voice_call::VoiceCallTurn {
                role: VoiceTurnRole::System,
                text: notice.into(),
                session_title: None,
            });
            cx.notify();
        });
        window.render_frame(cx);
        let drawer = window.find("voice-call-drawer").bounds();
        let turn = window.find("voice-call-turn-0").bounds();
        assert!(
            turn.origin.x >= drawer.origin.x,
            "turn left {} is left of drawer left {}",
            turn.origin.x,
            drawer.origin.x
        );
        let turn_right = turn.origin.x + turn.size.width;
        let drawer_right = drawer.origin.x + drawer.size.width;
        assert!(
            turn_right <= drawer_right,
            "turn right {turn_right} is right of drawer right {drawer_right}"
        );
        assert!(turn.size.height > gpui_kit::px(0.0));
    })
    .unwrap();
}

#[gpui_kit::test]
fn opening_drawer_and_new_turns_scroll_to_the_newest_message(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, point};
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);

        view.update(cx, |v, cx| {
            for i in 0..12 {
                v.handle_voice_call_utterance(
                    &format!(
                        "Message {i}: check the deployment status of every service and report back when all of them are healthy again."
                    ),
                    cx,
                );
                v.handle_voice_call_barge_in(cx);
            }
        });
        drain_requests(&mut fixture.rx);
        window.render_frame(cx);
        assert!(window.try_find("voice-call-drawer").is_none());

        // Opening the drawer lands on the newest turn already in the call.
        window.click("voice-call-drawer-btn", cx);
        window.render_frame(cx);
        let drawer = view.read(cx).voice_call.drawer_scroll.clone();
        assert!(
            drawer.max_offset().y > px(0.0),
            "turns must overflow the drawer to prove scrolling"
        );
        assert_eq!(
            drawer.offset().y,
            -drawer.max_offset().y,
            "opening the drawer scrolls to the newest turn"
        );

        // Manual scroll away from the bottom, then a new assistant turn arrives.
        window.scroll(
            "voice-call-turns",
            ScrollDelta::Pixels(point(px(0.0), px(1000.0))),
            cx,
        );
        window.render_frame(cx);
        assert!(
            drawer.offset().y > -drawer.max_offset().y,
            "manual scroll must move the drawer up"
        );

        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("What is the current status", cx);
        });
        let (request_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        window.render_frame(cx);
        window.scroll(
            "voice-call-turns",
            ScrollDelta::Pixels(point(px(0.0), px(1000.0))),
            cx,
        );
        window.render_frame(cx);
        assert!(drawer.offset().y > -drawer.max_offset().y);

        let turns_before = view.read(cx).voice_call.turns.len();
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                reply(&request_id, "Every service is healthy and the release is live."),
                cx,
            );
        });
        assert_eq!(
            view.read(cx).voice_call.turns.len(),
            turns_before + 1,
            "assistant reply must append a turn to the call drawer"
        );
        window.render_frame(cx);
        assert_eq!(
            drawer.offset().y,
            -drawer.max_offset().y,
            "a new assistant turn scrolls the drawer to the bottom"
        );
        let last = view.read(cx).voice_call.turns.len() - 1;
        assert!(window.find(format!("voice-call-turn-{last}")).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn drawer_scroll_wheel_is_isolated_from_the_background_chat(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, point};
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);
        view.update(cx, |v, cx| {
            v.main_surface = crate::state::MainSurface::Chat;
            v.history.messages = (0..40)
                .map(|index| ChatMessage {
                    id: format!("voice-wheel-{index}"),
                    role: MessageRole::User,
                    text: format!("Message {index}\nSecond line\nThird line"),
                    ..Default::default()
                })
                .collect();
            v.voice_call.drawer_open = true;
            for i in 0..12 {
                v.handle_voice_call_utterance(
                    &format!(
                        "Message {i}: check the deployment status of every service and report back when all of them are healthy again."
                    ),
                    cx,
                );
                v.handle_voice_call_barge_in(cx);
            }
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        let chat = view.read(cx).chat_state.scroll_handle.clone();
        let drawer = view.read(cx).voice_call.drawer_scroll.clone();
        assert!(
            chat.max_offset().y > px(0.0),
            "the background chat must overflow for this test to prove anything"
        );
        assert!(
            drawer.max_offset().y > px(0.0),
            "the drawer turns must overflow for this test to prove anything"
        );
        chat.scroll_to_bottom();
        window.render_frame(cx);
        let chat_before = chat.offset();
        let drawer_before = drawer.offset();

        window.scroll(
            "voice-call-turns",
            ScrollDelta::Pixels(point(px(0.0), px(400.0))),
            cx,
        );
        window.render_frame(cx);
        assert_ne!(
            drawer.offset().y,
            drawer_before.y,
            "a wheel over the drawer scrolls the drawer itself"
        );
        assert_eq!(
            chat.offset().y,
            chat_before.y,
            "a wheel over the drawer must not scroll the background chat"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn call_pill_and_drawer_render_in_day_and_night(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        view.update(cx, |v, cx| {
            v.voice_call.drawer_open = true;
            v.voice_call.settings_open = true;
            v.handle_voice_call_utterance("Tell Beta to run the tests", cx);
        });
        let (request_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        view.update(cx, |v, cx| {
            v.handle_bridge_event(
                reply(
                    &request_id,
                    "On it.\nACTION: SEND_TO_SESSION call-beta | run the tests",
                ),
                cx,
            )
        });
        for preference in [
            multibot_core::ThemePreference::Day,
            multibot_core::ThemePreference::Night,
        ] {
            crate::theme::apply_theme_preference(preference, window.appearance(), cx);
            view.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
            for id in [
                "voice-call-pill",
                "voice-call-settings",
                "voice-call-drawer",
                "voice-call-turn-0",
                "voice-call-turn-1",
                "voice-call-turn-2",
            ] {
                assert!(window.find(id).visible(), "{preference:?}: {id}");
            }
        }
    })
    .unwrap();
}

fn say(view: &Entity<MultibotView>, text: &str, cx: &mut App) {
    view.update(cx, |v, cx| {
        v.handle_voice_call_audio_event(CallAudioEvent::Utterance(text.into()), cx)
    });
}

fn user_turns(view: &Entity<MultibotView>, cx: &App) -> Vec<String> {
    view.read(cx)
        .voice_call
        .turns
        .iter()
        .filter(|turn| turn.role == VoiceTurnRole::User)
        .map(|turn| turn.text.clone())
        .collect()
}

#[gpui_kit::test]
fn barge_in_bumps_request_seq_and_blocks_stale_tts_chunks(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let _fixture = start_call_with_sessions(&view, cx);
        say(&view, "Tell Beta to run the tests", cx);
        view.update(cx, |v, cx| {
            let stale_seq = v.voice_call.request_seq;
            assert!(v.play_voice_call_speech(stale_seq, SpeechStream::Chunk(vec![0; 2]), cx));
            assert_eq!(v.voice_call.phase, VoiceCallPhase::Speaking);

            v.handle_voice_call_audio_event(CallAudioEvent::BargeIn, cx);
            assert_eq!(v.voice_call.phase, VoiceCallPhase::Listening);
            assert!(v.voice_call.pending_request_id.is_none());
            assert_ne!(v.voice_call.request_seq, stale_seq);

            // Even once the call thinks again, the old reply cannot resume.
            v.voice_call.phase.start_thinking();
            assert!(!v.play_voice_call_speech(stale_seq, SpeechStream::Chunk(vec![0; 2]), cx));
            assert_eq!(v.voice_call.phase, VoiceCallPhase::Thinking);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn reply_arriving_while_user_is_speaking_stays_silent(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);
        say(&view, "What should Beta do next", cx);
        let (request_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        view.update(cx, |v, cx| {
            v.handle_voice_call_audio_event(CallAudioEvent::SpeechActive(true), cx);
            v.handle_bridge_event(reply(&request_id, "Beta should run the full test suite."), cx);
        });
        {
            let call = &view.read(cx).voice_call;
            assert_eq!(call.phase, VoiceCallPhase::Listening);
            assert_eq!(
                call.turns.last().unwrap().text,
                "Beta should run the full test suite."
            );
        }

        // Nothing was played, so the same words from the user are speech, not echo.
        say(&view, "Beta should run the full test suite", cx);
        assert_eq!(
            user_turns(&view, cx),
            [
                "What should Beta do next",
                "Beta should run the full test suite"
            ]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn words_added_while_thinking_join_the_unanswered_turn(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);

        say(&view, "Tell Beta to run the tests", cx);
        let (stale_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("first half sent");
        say(&view, "um", cx);
        assert_eq!(
            view.read(cx).voice_call.pending_request_id.as_deref(),
            Some(stale_id.as_str()),
            "a hesitation noise must not cancel the reply"
        );

        say(&view, "before it ships the release", cx);
        let whole = "Tell Beta to run the tests before it ships the release";
        assert_eq!(user_turns(&view, cx), [whole]);
        let (request_id, _, prompt) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("whole thought sent");
        assert!(prompt.contains(&format!("User: {whole}\nAssistant:")));
        assert_eq!(
            prompt.matches("Tell Beta to run the tests").count(),
            1,
            "the first half must not also appear in the call history"
        );
        assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Thinking);

        view.update(cx, |v, cx| {
            v.handle_bridge_event(reply(&stale_id, "Half an answer."), cx);
            v.handle_bridge_event(reply(&request_id, "Will do."), cx);
        });
        let turns = &view.read(cx).voice_call.turns;
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].text, "Will do.");

        // The answered turn is closed: the next words start a new one.
        say(&view, "Thanks", cx);
        assert_eq!(user_turns(&view, cx), [whole, "Thanks"]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn unfinished_fragment_is_held_until_the_rest_arrives(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);

            say(&view, "I was thinking we should maybe and", cx);
            assert!(voice_turn_request(&drain_requests(&mut fixture.rx)).is_none());
            assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Listening);
            assert_eq!(user_turns(&view, cx), ["I was thinking we should maybe and"]);

            say(&view, "switch to Beta", cx);
            let whole = "I was thinking we should maybe and switch to Beta";
            assert_eq!(user_turns(&view, cx), [whole]);
            let (_, _, prompt) =
                voice_turn_request(&drain_requests(&mut fixture.rx)).expect("whole thought sent");
            assert!(prompt.contains(&format!("User: {whole}\nAssistant:")));
            assert!(view.read(cx).voice_call.buffered_utterance.is_none());
            fixture.rx
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert!(
        voice_turn_request(&drain_requests(&mut rx)).is_none(),
        "the cancelled hold timer must not send the fragment again"
    );
}

#[gpui_kit::test]
fn held_fragment_is_sent_only_after_real_silence(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            say(&view, "Tell Beta to run the tests and", cx);
            view.update(cx, |v, cx| {
                v.handle_voice_call_audio_event(CallAudioEvent::SpeechActive(true), cx)
            });
            fixture.rx
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert!(
        voice_turn_request(&drain_requests(&mut rx)).is_none(),
        "the fragment must not be sent while the user is talking"
    );

    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |v, cx| {
            v.handle_voice_call_audio_event(CallAudioEvent::SpeechActive(false), cx)
        });
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(2_100));
    cx.run_until_parked();
    assert!(voice_turn_request(&drain_requests(&mut rx)).is_none());
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    let (_, _, prompt) = voice_turn_request(&drain_requests(&mut rx)).expect("fragment sent");
    assert!(prompt.contains("User: Tell Beta to run the tests and\nAssistant:"));
    cx.update_window(handle, |_, _window, cx| {
        assert_eq!(user_turns(&view, cx), ["Tell Beta to run the tests and"]);
        assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Thinking);
    })
    .unwrap();
}

#[gpui_kit::test]
fn filler_is_ignored_and_hanging_up_drops_a_held_fragment(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            say(&view, "um", cx);
            assert!(view.read(cx).voice_call.turns.is_empty());
            assert!(view.read(cx).voice_call.buffered_utterance.is_none());
            assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Listening);

            say(&view, "Tell Beta to", cx);
            assert!(view.read(cx).voice_call.buffered_utterance.is_some());
            view.update(cx, |v, cx| v.end_voice_call(cx));
            assert!(view.read(cx).voice_call.buffered_utterance.is_none());
            assert!(view.read(cx).voice_call.hold_task.is_none());
            fixture.rx
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert!(voice_turn_request(&drain_requests(&mut rx)).is_none());
}

#[gpui_kit::test]
fn wait_reply_stays_silent_and_joins_the_next_words(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            say(&view, "The thing I want from Beta is", cx);
            let (request_id, _, _) =
                voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
            view.update(cx, |v, cx| {
                v.handle_bridge_event(reply(&request_id, "[[WAIT]]"), cx)
            });
            let call = &view.read(cx).voice_call;
            assert_eq!(call.phase, VoiceCallPhase::Listening);
            assert_eq!(call.turns.len(), 1, "a wait reply adds no agent turn");
            assert!(call.last_spoken.is_empty());
            fixture.rx
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert!(
        voice_turn_request(&drain_requests(&mut rx)).is_none(),
        "the agent already saw this thought, so silence must not send it again"
    );
    cx.update_window(handle, |_, _window, cx| {
        say(&view, "a full test run", cx);
        let whole = "The thing I want from Beta is a full test run";
        assert_eq!(user_turns(&view, cx), [whole]);
        let (_, _, prompt) =
            voice_turn_request(&drain_requests(&mut rx)).expect("whole thought sent");
        assert!(prompt.contains(&format!("User: {whole}\nAssistant:")));
    })
    .unwrap();
}

#[gpui_kit::test]
fn hanging_up_saves_the_transcript_once_and_never_prompts(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("Is the release live?", cx)
        });
        let (request_id, _, _) =
            voice_turn_request(&drain_requests(&mut fixture.rx)).expect("voice turn sent");
        view.update(cx, |v, cx| {
            v.handle_bridge_event(reply(&request_id, "Yes, it is live."), cx)
        });
        drain_requests(&mut fixture.rx);

        window.render_frame(cx);
        window.click("voice-call-hangup-btn", cx);
        view.update(cx, |v, cx| v.end_voice_call(cx));
        let requests = drain_requests(&mut fixture.rx);
        let saved: Vec<_> = requests
            .iter()
            .filter_map(|request| match request {
                ClientRequest::SaveVoiceTranscript {
                    session_id,
                    session_title,
                    turns,
                } => Some((session_id.as_str(), session_title.as_str(), turns)),
                _ => None,
            })
            .collect();
        assert_eq!(saved.len(), 1);
        let (session_id, session_title, turns) = saved[0];
        assert_eq!((session_id, session_title), ("call-alpha", "Alpha"));
        let turns: Vec<_> = turns
            .iter()
            .map(|turn| (turn.role.as_str(), turn.text.as_str()))
            .collect();
        assert_eq!(
            turns,
            [
                ("user", "Is the release live?"),
                ("assistant", "Yes, it is live.")
            ]
        );
        assert!(!requests.iter().any(|request| matches!(
            request,
            ClientRequest::SendPrompt { .. } | ClientRequest::SteerSession { .. }
        )));
    })
    .unwrap();
}

#[gpui_kit::test]
fn hanging_up_a_call_without_user_turns_saves_nothing(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);
        view.update(cx, |v, cx| v.end_voice_call(cx));
        assert!(
            !drain_requests(&mut fixture.rx)
                .iter()
                .any(|request| matches!(request, ClientRequest::SaveVoiceTranscript { .. }))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_disconnected_hang_up_says_the_transcript_was_not_saved(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let _fixture = start_call_with_sessions(&view, cx);
        view.update(cx, |v, cx| {
            v.handle_voice_call_utterance("Is the release live?", cx);
            v.connection.daemon_tx = None;
            v.end_voice_call(cx);
        });
        let notice = view.read(cx).notice.clone().unwrap_or_default();
        assert!(notice.contains("Could not save the voice call"), "{notice}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn saved_transcript_shows_one_quiet_line_until_the_next_message(cx: &mut TestAppContext) {
    fn receipt_text(window: &gpui_kit::Window) -> Option<String> {
        let path = window.try_find("voice-transcript-receipt")?.path().to_vec();
        gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|text| text.path().starts_with(&path))
            .map(|text| text.text().to_string())
    }
    let saved = |session_id: &str, turn_count| {
        UiBridgeEvent::Server(ServerEvent::VoiceTranscriptSaved {
            session_id: session_id.into(),
            transcript_id: "vc-1".into(),
            turn_count,
            saved_at_ms: 42,
        })
    };
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        let fixture = start_call_with_sessions(&view, cx);
        view.update(cx, |v, cx| {
            v.main_surface = crate::state::MainSurface::Chat;
            v.history.messages = vec![ChatMessage {
                id: "earlier".into(),
                role: MessageRole::User,
                text: "Earlier message".into(),
                ..Default::default()
            }];
            v.end_voice_call(cx);
            v.handle_bridge_event(saved("call-beta", 9), cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("voice-transcript-receipt").is_none());

        view.update(cx, |v, cx| {
            v.handle_bridge_event(saved("call-alpha", 3), cx)
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            receipt_text(window).as_deref(),
            Some("Main chat received voice call transcript (3 turns)")
        );
        assert_eq!(view.read(cx).history.messages.len(), 1);

        view.update(cx, |v, cx| {
            v.dispatch_text_prompt_for_session(
                "local",
                fixture.alpha.clone(),
                "Ship it".into(),
                None,
                false,
                cx,
            )
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("voice-transcript-receipt").is_none());
    })
    .unwrap();
}

const SCREENSHOT_SECTION: &str = "Attached screenshots from the main chat";

/// Bytes the image sniffer accepts as a PNG, different for every `name`.
fn png_bytes(name: &str) -> Vec<u8> {
    [&b"\x89PNG\r\n\x1a\n"[..], name.as_bytes()].concat()
}

fn encoded_png(name: &str) -> String {
    multibot_core::voice_call::encode_voice_turn_image(&png_bytes(name), None)
        .expect("valid png")
        .data_base64
}

/// The prompt and the encoded screenshots of the one voice turn in `requests`.
fn voice_turn_images(requests: Vec<ClientRequest>) -> (String, Vec<String>) {
    let mut turns = requests.into_iter().filter_map(|request| match request {
        ClientRequest::VoiceTurn { prompt, images, .. } => {
            assert!(images.iter().all(|image| image.media_type == "image/png"));
            let data = images.into_iter().map(|image| image.data_base64).collect();
            Some((prompt, data))
        }
        _ => None,
    });
    let turn = turns.next().expect("voice turn sent");
    assert!(turns.next().is_none(), "exactly one voice turn is sent");
    turn
}

fn stage_screenshot(view: &mut MultibotView, path: &std::path::Path) {
    view.chat_state
        .pending_attachments
        .push(crate::chat_view::StagedAttachment {
            path: path.to_path_buf(),
            is_image: true,
            size_bytes: 1,
            inserted_token: String::new(),
        });
}

#[gpui_kit::test]
fn a_screenshot_staged_in_the_composer_goes_with_the_voice_turn(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pasted.png");
    std::fs::write(&path, png_bytes("staged")).unwrap();
    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            view.update(cx, |v, _| stage_screenshot(v, &path));
            say(&view, "What does this screenshot show", cx);
            assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Thinking);
            fixture.rx
        })
        .unwrap();
    cx.run_until_parked();
    let (prompt, images) = voice_turn_images(drain_requests(&mut rx));
    assert_eq!(images, [encoded_png("staged")]);
    assert!(prompt.contains(SCREENSHOT_SECTION));
    assert!(prompt.contains("screenshot pasted in composer"));
    assert!(prompt.contains("User: What does this screenshot show\nAssistant:"));
    cx.update_window(handle, |_, _window, cx| {
        assert!(view.read(cx).voice_call.pending_request_id.is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn screenshots_in_recent_chat_messages_go_with_the_voice_turn(cx: &mut TestAppContext) {
    use crate::chat_view::{image_cache_path, image_ext_from_url, write_image_cache_atomically};
    use multibot_proto::{ChatMessage, MessageBlock, MessageRole};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("block.png");
    std::fs::write(&path, png_bytes("block")).unwrap();
    let url = format!(
        "https://screencast2.com/voice-vision-{}.png",
        std::process::id()
    );
    let cached = image_cache_path(&url, image_ext_from_url(&url));
    write_image_cache_atomically(&cached, &png_bytes("linked")).unwrap();

    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            view.update(cx, |v, _| {
                v.history.messages = vec![
                    ChatMessage {
                        id: "m1".into(),
                        role: MessageRole::User,
                        blocks: vec![MessageBlock::Image {
                            url: None,
                            local_path: Some(path.to_string_lossy().into_owned()),
                            alt: String::new(),
                        }],
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "m2".into(),
                        role: MessageRole::User,
                        text: format!("Compare it with {url}"),
                        ..Default::default()
                    },
                ];
            });
            say(&view, "Which one looks better", cx);
            fixture.rx
        })
        .unwrap();
    cx.run_until_parked();
    let _ = std::fs::remove_file(&cached);
    let (prompt, images) = voice_turn_images(drain_requests(&mut rx));
    assert_eq!(
        images,
        [encoded_png("linked"), encoded_png("block")],
        "newest message first"
    );
    assert!(prompt.contains(SCREENSHOT_SECTION));
    assert!(prompt.contains("- user: [screenshot]\n"));
}

#[gpui_kit::test]
fn one_upload_with_several_local_copies_goes_with_the_voice_turn_once(cx: &mut TestAppContext) {
    use crate::chat_view::{uploaded_file_cache_path, write_image_cache_atomically};
    use multibot_proto::{ChatMessage, MessageBlock, MessageRole};

    let sess = format!(
        "voice-dedupe-{}-{}",
        std::process::id(),
        multibot_core::workspaces::now_unix_ms()
    );
    let tilde = format!("~/.multibot/uploads/{sess}/shot.png");
    let home = format!("/home/valentin/.multibot/uploads/{sess}/shot.png");
    let cached = [&tilde, &home].map(|raw| uploaded_file_cache_path(raw, "shot.png"));
    for path in &cached {
        write_image_cache_atomically(path, &png_bytes("cached")).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("shot.png");
    std::fs::write(&original, png_bytes("original")).unwrap();

    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            view.update(cx, |v, _| {
                // Stands in for the upload existing on this machine at its own path.
                v.chat_state
                    .cached_image_paths
                    .get_mut()
                    .insert(home.clone(), Some(original.clone()));
                v.history.messages = vec![
                    ChatMessage {
                        id: "m1".into(),
                        role: MessageRole::User,
                        text: tilde.clone(),
                        ..Default::default()
                    },
                    ChatMessage {
                        id: "m2".into(),
                        role: MessageRole::User,
                        blocks: vec![
                            MessageBlock::Text { text: home.clone() },
                            MessageBlock::Image {
                                url: None,
                                local_path: Some(home.clone()),
                                alt: String::new(),
                            },
                        ],
                        ..Default::default()
                    },
                ];
            });
            say(&view, "What does this screenshot show", cx);
            fixture.rx
        })
        .unwrap();
    cx.run_until_parked();
    for path in cached {
        let _ = std::fs::remove_file(path);
    }
    let (_, images) = voice_turn_images(drain_requests(&mut rx));
    assert_eq!(images, [encoded_png("original")]);
}

#[gpui_kit::test]
fn a_voice_turn_without_screenshots_is_sent_at_once(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, _window, cx| {
        let mut fixture = start_call_with_sessions(&view, cx);
        drain_requests(&mut fixture.rx);
        say(&view, "What is Alpha doing right now", cx);
        let (prompt, images) = voice_turn_images(drain_requests(&mut fixture.rx));
        assert!(images.is_empty());
        assert!(!prompt.contains(SCREENSHOT_SECTION));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_screenshot_too_tall_for_claude_is_left_out_of_the_voice_turn(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tall.png");
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(100_u32.to_be_bytes());
    png.extend(8_001_u32.to_be_bytes());
    png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    std::fs::write(&path, png).unwrap();
    assert_eq!(
        crate::chat_view::read_image_dimensions(&path),
        Some((100, 8_001))
    );
    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            view.update(cx, |v, _| stage_screenshot(v, &path));
            say(&view, "What does this screenshot show", cx);
            fixture.rx
        })
        .unwrap();
    cx.run_until_parked();
    let (prompt, images) = voice_turn_images(drain_requests(&mut rx));
    assert!(images.is_empty());
    assert!(!prompt.contains(SCREENSHOT_SECTION));
}

#[gpui_kit::test]
fn barging_in_while_a_screenshot_loads_cancels_the_turn(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pasted.png");
    std::fs::write(&path, png_bytes("cancelled")).unwrap();
    let (handle, view) = open_test_view_with_entity(cx);
    let mut rx = cx
        .update_window(handle, |_, _window, cx| {
            let mut fixture = start_call_with_sessions(&view, cx);
            drain_requests(&mut fixture.rx);
            view.update(cx, |v, _| stage_screenshot(v, &path));
            say(&view, "What does this screenshot show", cx);
            view.update(cx, |v, cx| v.handle_voice_call_barge_in(cx));
            fixture.rx
        })
        .unwrap();
    cx.run_until_parked();
    assert!(voice_turn_request(&drain_requests(&mut rx)).is_none());
    cx.update_window(handle, |_, _window, cx| {
        assert_eq!(view.read(cx).voice_call.phase, VoiceCallPhase::Listening);
    })
    .unwrap();
}
