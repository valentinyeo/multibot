use super::*;

#[gpui_kit::test]
fn test_round7_chat_find_slash_picker_and_message_nav_restore_focus_after_modals(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let s1 = make_session("r7-chat-1", AgentKind::Claude, "Chat Focus Test", false);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.sessions = vec![s1.clone()];
            v.selection.selected_session = Some(s1.clone());
            v.history.messages = vec![
                ChatMessage {
                    id: "m0".into(),
                    role: MessageRole::Assistant,
                    text: "First needle message".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "m1".into(),
                    role: MessageRole::Assistant,
                    text: "Second needle message".into(),
                    ..Default::default()
                },
            ];
            v.sidebar_state.mode = SidebarMode::Open;
            v.settings.sidebar_mode = SidebarMode::Open;
            cx.notify();
        });
        window.render_frame(cx);

        // =================================================================
        // Trace 2A: Chat Find (`Ctrl+F`) survives Ctrl+K, F1, Table Modal,
        //           and Update Card button clicks with full live keyboard input
        // =================================================================
        window.press("ctrl-f", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        for ch in ["n", "e", "e", "d", "l", "e"] {
            window.press(ch, cx);
        }
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.find_query, "needle");
        assert_eq!(view.read(cx).chat_state.find_matches.len(), 2);
        assert_eq!(view.read(cx).chat_state.find_current, 0);

        // 2A-1: Ctrl+K -> Esc restores Find focus
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(view.read(cx).chat_state.find_open);
        assert!(
            view.read(cx)
                .chat_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Ctrl+K -> Esc must restore #chat-panel-root focus while Chat Find is open"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_current,
            1,
            "Enter must advance Find match immediately after Ctrl+K -> Esc"
        );
        window.press("f3", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_current,
            0,
            "F3 must advance/wrap Find match immediately after Ctrl+K -> Esc"
        );
        window.press("x", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.find_query, "needlex");
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.find_query, "needle");

        // 2A-2: F1 (`ActiveModal::Shortcuts`) blocks Find input while open, restores on Esc
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        window.press("z", cx);
        window.press("backspace", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_query,
            "needle",
            "F1 Shortcuts must block Find typing/Backspace while open"
        );
        assert_eq!(
            view.read(cx).chat_state.find_current,
            0,
            "F1 Shortcuts must block Find Enter while open"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(view.read(cx).chat_state.find_open);
        assert!(
            view.read(cx)
                .chat_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "F1 -> Esc must restore #chat-panel-root focus while Chat Find is open"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_current,
            1,
            "Find Enter must work immediately after F1 -> Esc"
        );

        // 2A-3: Table Modal -> Esc restores Find focus
        let table = crate::table_modal::parse_table("| A | B |\n|---|---|\n| 1 | 2 |")
            .expect("valid table");
        view.update(cx, |v, cx| {
            v.open_table_modal(table.clone(), "Find Test Table", cx);
            v.focus_table_modal(window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).table_modal_state.is_open());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).table_modal_state.is_open());
        assert!(view.read(cx).chat_state.find_open);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_current,
            0,
            "Find Enter must work immediately after Table Modal -> Esc"
        );

        // 2A-4: Clicking Update Card "Later" button restores Find focus
        let rel = ReleaseInfo {
            version: "9.9.7".into(),
            tag: "v9.9.7".into(),
            published_at: "2026-11-26T00:00:00Z".into(),
            notes: vec!["Faster switching".into()],
            asset: WindowsAssetInfo {
                asset_name: "multibot-windows-x64.zip".into(),
                url: "https://github.com/valentinyeo/multibot/releases/download/v9.9.7/multibot-windows-x64.zip".into(),
                sha256: "a".repeat(64),
                size_bytes: 1024,
                multibot_exe_sha256: "b".repeat(64),
                multibotd_linux_x86_64_sha256: "c".repeat(64),
                multibotd_exe_sha256: None,
            },
        };
        view.update(cx, |v, cx| {
            v.update_ui.set_update_state(UpdateState::Available(rel));
            cx.notify();
        });
        window.render_frame(cx);
        window.click("update-later-btn", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.find_open);
        window.press("q", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.find_query,
            "needleq",
            "Find typing must work immediately after clicking Update Card Later button"
        );

        // Close Find cleanly
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).chat_state.find_open);

        // =================================================================
        // Trace 2B: Slash Picker (`Ctrl+/` and `/`) survives Ctrl+K, F1,
        //           and Table Modal with live Down/Tab/Enter + typing
        // =================================================================
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert!(view.read(cx).slash_picker_state.filtered.len() >= 2);

        // 2B-1: Ctrl+K -> Esc restores prompt_input focus inside #chat-panel-root
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert!(
            view.read(cx)
                .inputs.prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "Ctrl+K -> Esc must restore prompt_input focus while Slash Picker is open"
        );
        let sel_before = view.read(cx).slash_picker_state.selected;
        window.press("down", cx);
        window.render_frame(cx);
        assert_ne!(
            view.read(cx).slash_picker_state.selected,
            sel_before,
            "Down arrow must navigate Slash Picker immediately after Ctrl+K -> Esc"
        );

        // 2B-2: F1 -> Esc blocks underlying Slash Picker/composer while open, restores on Esc
        let sel_before_f1 = view.read(cx).slash_picker_state.selected;
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        window.press("down", cx);
        window.press("c", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).slash_picker_state.selected, sel_before_f1);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_ref(), "");
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(view.read(cx).slash_picker_state.is_open());
        assert!(
            view.read(cx)
                .inputs.prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "F1 -> Esc must restore prompt_input focus while Slash Picker is open"
        );
        // Typing filter characters into composer + Tab accepting must work immediately!
        window.press("/", cx);
        window.press("p", cx);
        window.press("l", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).inputs.prompt_input.read(cx).value().as_ref(), "/pl");
        assert!(view.read(cx).slash_picker_state.is_open());

        // 2B-3: Table Modal -> Esc restores Slash Picker focus so Tab accepts cleanly
        view.update(cx, |v, cx| {
            v.open_table_modal(table, "Slash Test Table", cx);
            v.focus_table_modal(window, cx);
        });
        window.render_frame(cx);
        assert!(view.read(cx).table_modal_state.is_open());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).table_modal_state.is_open());
        assert!(view.read(cx).slash_picker_state.is_open());
        assert!(
            view.read(cx)
                .inputs.prompt_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        window.press("tab", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).slash_picker_state.is_open(),
            "Tab must accept Slash Picker command immediately after Table Modal -> Esc"
        );
        assert!(
            view.read(cx)
                .inputs.prompt_input
                .read(cx)
                .value()
                .starts_with("/plan"),
            "Tab must insert accepted slash command into composer"
        );

        // =================================================================
        // Trace 2C: Empty-composer Message Navigation (`Up`), Reply (`Enter`), Reactions (`r`)
        //           survive Ctrl+K -> Esc and F1 -> Esc with full Up/Down/Enter
        // =================================================================
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
                inp.focus(window, cx);
            });
        });
        window.render_frame(cx);

        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));

        // Ctrl+K -> Esc must keep Message Nav responsive
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, Some(1));
        assert!(
            view.read(cx)
                .chat_state
                .focus_handle
                .as_ref()
                .is_some_and(|fh| fh.is_focused(window)),
            "Ctrl+K -> Esc must restore #chat-panel-root focus during Message Navigation"
        );
        window.press("up", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.focused_message_idx,
            Some(0),
            "Up must move Message Nav highlight immediately after Ctrl+K -> Esc"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).chat_state.reply_quote.is_some(),
            "Enter replies directly"
        );
        assert!(!view.read(cx).chat_state.message_action_menu_open);
        window.press("up", cx);
        window.press("r", cx);
        window.render_frame(cx);
        assert!(view.read(cx).chat_state.reaction_picker_open);
        assert_eq!(view.read(cx).chat_state.message_action_index, 0);

        // F1 -> Esc while Action Menu is open must keep Down/Enter responsive
        window.press("f1", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Shortcuts);
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.message_action_index,
            0,
            "F1 Shortcuts must block Action Menu Down while open"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        assert!(view.read(cx).chat_state.message_action_menu_open);
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).chat_state.message_action_index,
            1,
            "Down must advance Message Action Menu selection immediately after F1 -> Esc"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).chat_state.message_action_menu_open,
            "Enter must execute selected Message Action Menu item immediately after F1 -> Esc"
        );
    })
    .unwrap();
}
