use super::*;

#[gpui_kit::test]
fn account_settings_and_palette_keep_secrets_out_of_saved_voice_settings(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-account", cx);
        window.render_frame(cx);
        assert!(window.try_find("account-sign-in").is_some());
        assert!(window.try_find("account-sign-out").is_none());
        let catalog = view.read(cx).build_palette_command_catalog(now_unix_ms());
        assert!(
            catalog
                .iter()
                .any(|c| c.label == "Account: Sign in to Multibot")
        );
        assert!(catalog.iter().any(|c| c.label == "Account: Sign out"));
        let local_key = view.read(cx).settings.voice.api_key.clone();
        let local_cohere_key = view.read(cx).settings.voice.cohere_api_key.clone();
        {
            let store = cx.global_mut::<SharedAppStore>();
            store.account.email = Some("user@example.com".into());
            store.account.deepgram_key = Some("account-test-key".into());
            store.account.cohere_key = Some("account-cohere-key".into());
            store.account.status = "Deepgram key synced from account".into();
            store.bump_revision();
        }
        view.update(cx, |_, cx| cx.notify());
        window.render_frame(cx);
        assert!(window.try_find("account-email").is_some());
        assert!(window.try_find("account-sync").is_some());
        assert!(window.try_find("account-sign-out").is_some());
        assert!(window.try_find("account-sign-in").is_none());
        assert_eq!(view.read(cx).settings.voice.api_key, local_key);
        assert_eq!(view.read(cx).settings.voice.cohere_api_key, local_cohere_key);
        assert!(
            !format!("{:?}", cx.global::<SharedAppStore>().account).contains("account-test-key")
        );
        assert!(
            !format!("{:?}", cx.global::<SharedAppStore>().account).contains("account-cohere-key")
        );
        view.update(cx, |v, cx| {
            cx.global_mut::<SharedAppStore>().account.busy = true;
            v.start_account_job(crate::account::AccountJob::SignOut, cx);
        });
        assert!(cx.global::<SharedAppStore>().account.email.is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn focused_composer_ctrl_d_dictates_and_shift_d_still_copies_code(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            // An invalid manual override makes this independent of host credentials/audio.
            v.settings.voice.api_key = "invalid key".into();
            v.history.messages = vec![ChatMessage {
                role: MessageRole::Assistant,
                text: "```rust\nlet answer = 42;\n```".into(),
                ..Default::default()
            }];
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Unsent draft", window, cx);
                input.focus(window, cx);
            });
            cx.notify();
        });
        window.render_frame(cx);
        window.press("ctrl-d", cx);
        assert!(view.read(cx).notice.as_deref().unwrap().contains("API key"));
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_str(),
            "Unsent draft"
        );
        view.update(cx, |v, _| {
            v.notice = None;
            v.voice.phase.start();
        });
        window.press("ctrl-shift-d", cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("let answer = 42;")
        );
        assert_eq!(
            view.read(cx).voice.phase,
            multibot_core::voice::DictationPhase::Listening
        );
        window.press("ctrl-alt-d", cx);
        assert_eq!(
            view.read(cx).voice.phase,
            multibot_core::voice::DictationPhase::Listening
        );
        window.press("ctrl-d", cx);
        assert_eq!(
            view.read(cx).voice.phase,
            multibot_core::voice::DictationPhase::Finishing
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_str(),
            "Unsent draft"
        );
        view.update(cx, |v, _| v.voice.phase.start());
        window.press("ctrl-shift-space", cx);
        assert_eq!(
            view.read(cx).voice.phase,
            multibot_core::voice::DictationPhase::Finishing
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn dictation_shortcut_and_mic_report_invalid_key_without_changing_draft(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.settings.voice.api_key = "invalid key".into();
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("Unsent draft", window, cx));
        });
        window.press("ctrl-shift-space", cx);
        assert!(view.read(cx).notice.as_deref().unwrap().contains("API key"));
        assert_eq!(
            view.read(cx).voice.phase,
            multibot_core::voice::DictationPhase::Off
        );
        view.update(cx, |v, _| v.notice = None);
        window.render_frame(cx);
        window.click("composer-voice", cx);
        assert!(view.read(cx).notice.as_deref().unwrap().contains("API key"));
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_str(),
            "Unsent draft"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn dictation_settings_save_language_and_key_and_escape_stops_listening(cx: &mut TestAppContext) {
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-voice", cx);
        window.render_frame(cx);
        assert!(window.try_find("deepgram-api-key").is_some());
        assert!(window.try_find("deepgram-language").is_some());
        view.update(cx, |v, cx| {
            v.inputs
                .deepgram_key_input
                .update(cx, |input, cx| input.set_value("test-key", window, cx));
            v.inputs
                .deepgram_language_input
                .update(cx, |input, cx| input.set_value("de", window, cx));
            v.settings.voice.agent_model = multibot_core::voice::VoiceAgentModel::SonnetLow;
        });
        window.click("save-deepgram-settings", cx);
        assert_eq!(
            view.read(cx).settings.voice.agent_model,
            multibot_core::voice::VoiceAgentModel::SonnetLow,
            "saving dictation settings keeps the voice brain"
        );
        assert_eq!(view.read(cx).settings.voice.api_key, "test-key");
        assert_eq!(view.read(cx).settings.voice.language, "de");
        assert_eq!(cx.global::<SharedAppStore>().settings.voice.language, "de");
        window.press("escape", cx);
        view.update(cx, |v, cx| {
            v.voice.phase.start();
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Keep this draft", window, cx);
                input.focus(window, cx);
            });
        });
        window.press("escape", cx);
        assert_eq!(
            view.read(cx).voice.phase,
            multibot_core::voice::DictationPhase::Off
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_str(),
            "Keep this draft"
        );
        view.update(cx, |v, _| {
            v.voice.phase.start();
            v.set_main_surface(MainSurface::Inbox);
            assert_eq!(v.voice.phase, multibot_core::voice::DictationPhase::Off);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_voice_provider_keeps_both_keys_and_cohere_errors_stay_in_the_notice(
    cx: &mut TestAppContext,
) {
    use multibot_core::voice::VoiceProvider;

    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-,", cx);
        window.render_frame(cx);
        window.click("settings-tab-voice", cx);
        window.render_frame(cx);
        assert!(window.try_find("deepgram-api-key").is_some());
        assert!(window.try_find("cohere-api-key").is_none());

        window.click("voice-provider-cohere", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).settings.voice.provider,
            VoiceProvider::Cohere
        );
        assert!(window.try_find("cohere-api-key").is_some());
        assert!(window.try_find("deepgram-api-key").is_none());

        view.update(cx, |v, cx| {
            v.inputs.cohere_key_input.update(cx, |input, cx| {
                input.set_value("cohere-test-key", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("save-deepgram-settings", cx);
        assert_eq!(view.read(cx).settings.voice.cohere_api_key, "cohere-test-key");

        window.click("voice-provider-deepgram", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).settings.voice.provider,
            VoiceProvider::Deepgram
        );
        assert!(window.try_find("deepgram-api-key").is_some());
        view.update(cx, |v, cx| {
            v.inputs.deepgram_key_input.update(cx, |input, cx| {
                input.set_value("deepgram-test-key", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("save-deepgram-settings", cx);
        assert_eq!(view.read(cx).settings.voice.api_key, "deepgram-test-key");
        assert_eq!(view.read(cx).settings.voice.cohere_api_key, "cohere-test-key");
        {
            let shared = cx.global::<SharedAppStore>().settings.voice.clone();
            assert_eq!(shared.provider, VoiceProvider::Deepgram);
            assert_eq!(shared.api_key, "deepgram-test-key");
            assert_eq!(shared.cohere_api_key, "cohere-test-key");
        }

        window.click("voice-provider-cohere", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.cohere_key_input.update(cx, |input, cx| {
                input.set_value("cohere test key", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("save-deepgram-settings", cx);
        assert!(
            view.read(cx)
                .notice
                .as_deref()
                .unwrap()
                .contains("Cohere API key")
        );
        assert_eq!(view.read(cx).settings.voice.cohere_api_key, "cohere-test-key");
        assert_eq!(view.read(cx).settings.voice.api_key, "deepgram-test-key");

        // Close settings so the dictation shortcut runs on the chat surface.
        window.press("escape", cx);
        view.update(cx, |v, cx| {
            v.settings.voice.cohere_api_key = "invalid cohere key".into();
            v.notice = None;
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("Unsent draft", window, cx);
                input.focus(window, cx);
            });
        });
        window.press("ctrl-d", cx);
        assert!(
            view.read(cx)
                .notice
                .as_deref()
                .unwrap()
                .contains("Cohere API key")
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_str(),
            "Unsent draft"
        );
    })
    .unwrap();
}
