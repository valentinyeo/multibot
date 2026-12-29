use super::*;
use crate::chat_view::folding::{
    foldable_background_reply_ids, folded_update_preview, is_background_trigger_message,
};

const WORKER_PING: &str = "[Message from CLI]: [Worker done] MBRU-1 rc=0";
const NEWER: &str = "All three pull requests are merged.";

fn message(id: &str, role: MessageRole, text: &str) -> ChatMessage {
    ChatMessage {
        id: id.into(),
        role,
        text: text.into(),
        ..Default::default()
    }
}

fn user(id: &str, text: &str) -> ChatMessage {
    message(id, MessageRole::User, text)
}

fn reply(id: &str, text: &str) -> ChatMessage {
    message(id, MessageRole::Assistant, text)
}

/// One worker ping answered by `update`, then a newer ping and reply.
fn superseded(update: ChatMessage) -> Vec<ChatMessage> {
    vec![
        user("ping-1", WORKER_PING),
        update,
        user("ping-2", WORKER_PING),
        reply("newer", NEWER),
    ]
}

fn foldable(messages: &[ChatMessage]) -> Vec<String> {
    let mut ids: Vec<String> = foldable_background_reply_ids(messages, &HashSet::new())
        .into_iter()
        .collect();
    ids.sort();
    ids
}

fn folds(text: &str) -> bool {
    foldable(&superseded(reply("update", text))) == ["update"]
}

#[test]
fn only_automated_user_turns_are_background_triggers() {
    for text in [
        WORKER_PING,
        "[Message from CLI]: Work Hypertask Board 15 now",
        "[Message from Lead (9ca9)]: status\n[Multibot cross-session depth 1/4; no reply.]",
    ] {
        assert!(is_background_trigger_message(&user("u", text)), "{text}");
        assert!(!is_background_trigger_message(&reply("a", text)), "{text}");
    }
    for text in [
        "yes go ahead",
        "why did [Worker done] show up",
        "[Message from Lead (9ca9)]: no routing footer",
        "",
    ] {
        assert!(!is_background_trigger_message(&user("u", text)), "{text}");
    }
}

#[test]
fn old_short_replies_fold_and_the_newest_never_does() {
    let mut messages = vec![
        user("ping-1", WORKER_PING),
        reply("first", "Worker one is done."),
    ];
    assert!(foldable(&messages).is_empty(), "nothing newer yet");
    messages.extend([user("ping-2", WORKER_PING), reply("second", "Still running.")]);
    assert_eq!(foldable(&messages), ["first"]);
    messages.extend([user("human", "thanks"), reply("third", "Welcome.")]);
    assert_eq!(foldable(&messages), ["first", "second"]);
}

#[test]
fn a_tool_only_turn_does_not_supersede_the_newest_words() {
    let mut messages = vec![user("ping", WORKER_PING), reply("update", "Merged.")];
    messages.push(ChatMessage {
        blocks: vec![activity_tool("Bash", "ls", "", ToolStatus::Completed)],
        ..reply("tools", "")
    });
    assert!(foldable(&messages).is_empty());
}

#[test]
fn replies_that_may_answer_a_person_never_fold() {
    let direct = [
        user("human", "is it done"),
        reply("answer", "Yes, it is live."),
        user("ping", WORKER_PING),
        reply("newer", NEWER),
    ];
    assert!(foldable(&direct).is_empty(), "direct answer");

    let ping_in_between = [
        user("human", "is it done"),
        user("ping", WORKER_PING),
        reply("answer", "Yes, it is live."),
        reply("more", "The release is out."),
        user("ping-2", WORKER_PING),
        reply("newer", NEWER),
    ];
    assert!(
        foldable(&ping_in_between).is_empty(),
        "a ping landed before the answer"
    );

    let thumbs_up = [
        reply("start", "Ready."),
        user("like", "👍 to: Ready."),
        reply("answer", "Shipping it now."),
        user("ping", WORKER_PING),
        reply("newer", NEWER),
    ];
    assert!(foldable(&thumbs_up).is_empty(), "approval by reaction");

    let unknown_start = [reply("cut", "Done."), reply("newer", NEWER)];
    assert!(foldable(&unknown_start).is_empty(), "history starts mid-turn");
}

#[test]
fn problems_and_questions_never_fold() {
    assert!(folds("Merged and released."));
    for text in [
        "Should I merge it?",
        "Is this right (yes or no?)",
        "See [the ticket](https://example.com/a)?",
        "The build failed.",
        "Two failures left.",
        "Error in the release job.",
        "Blocked: the key is missing.",
        "The worker panicked.",
        "Alert from the server.",
        "Reverted the change.",
        "The link is broken.",
        "Access denied.",
        "I cannot reach the host.",
        "I couldn’t reach the host.",
        "Warning: disk is nearly full.",
        "Two tickets are waiting on you.",
    ] {
        assert!(!folds(text), "{text}");
    }
}

#[test]
fn status_footer_links_do_not_keep_a_reply_open() {
    let footer = "View: [Bugs](https://app.hypertask.ai/project?id=15&view=bugs)\nOpen: 3 · Done: 1h 2 · Loop: on (5m) · 12:30 CET";
    assert!(folds(&format!("**Merged.** Next ticket started.\n\n{footer}")));
    let limit = "a".repeat(360);
    assert!(folds(&format!("{limit}\n\n{footer}")));
    assert!(!folds(footer), "a footer alone is no update");
    assert!(!folds(&format!("Merge it?\n\n{footer}")));
}

#[test]
fn long_or_rich_replies_never_fold() {
    assert!(folds(&"é".repeat(360)));
    assert!(!folds(&"é".repeat(361)));
    assert!(folds("one\ntwo\n\nthree\nfour\nfive"));
    assert!(!folds("one\ntwo\nthree\nfour\nfive\nsix"));
    for text in [
        "Changed:\n```rust\nlet a = 1;\n```",
        "| Lane | Left |\n| --- | --- |\n| A | 3 |",
        "![shot](shot.png)",
        "Proof: https://screencast2.com/abc.png",
    ] {
        assert!(!folds(text), "{text}");
    }
    let mut diff_tool = activity_tool("Edit", "a.rs", "", ToolStatus::Completed);
    if let MessageBlock::ToolUse { diff, .. } = &mut diff_tool {
        *diff = Some(Default::default());
    }
    for block in [
        MessageBlock::Image {
            url: None,
            local_path: Some("/tmp/a.png".into()),
            alt: String::new(),
        },
        MessageBlock::QuestionPrompt {
            prompt_id: "p".into(),
            provider: String::new(),
            questions: vec![],
        },
        diff_tool,
        activity_tool("Bash", "ls", "", ToolStatus::Error),
    ] {
        let update = ChatMessage {
            blocks: vec![
                MessageBlock::Text {
                    text: "Done.".into(),
                },
                block.clone(),
            ],
            ..reply("update", "Done.")
        };
        assert!(foldable(&superseded(update)).is_empty(), "{block:?}");
    }
}

#[test]
fn find_hits_never_fold() {
    let messages = superseded(reply("update", "Merged."));
    assert!(foldable_background_reply_ids(&messages, &HashSet::from(["update"])).is_empty());
}

#[test]
fn preview_is_the_first_real_line_without_markdown() {
    assert_eq!(
        folded_update_preview("\n- **Merged** [Fold updates](https://example.com/1)\nmore"),
        "Merged Fold updates"
    );
    let long = folded_update_preview(&"word ".repeat(60));
    assert!(long.chars().count() <= 90 && long.ends_with('…'), "{long}");
}

fn open_chat(
    messages: Vec<ChatMessage>,
    cx: &mut TestAppContext,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<MultibotView>) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "fold-chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            v.history.messages = messages;
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view)
}

fn update_messages() -> Vec<ChatMessage> {
    superseded(reply("update", "**Merged.** Next one started.\nSecond line."))
}

fn is_folded(window: &Window) -> bool {
    let folded = window.try_find("folded-bg-update-1").is_some();
    assert_eq!(window.try_find("msg-bubble-1").is_none(), folded);
    folded
}

#[gpui_kit::test]
fn folded_update_opens_collapses_and_follows_the_setting(cx: &mut TestAppContext) {
    let (handle, view) = open_chat(update_messages(), cx);
    cx.update_window(handle, |_, window, cx| {
        assert!(is_folded(window));
        assert_eq!(window.find("folded-bg-update-1").expanded(), Some(false));
        assert!(window.find("msg-bubble-3").visible());
        assert!(window.try_find("folded-bg-update-3").is_none());
        assert!(
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|t| t.text() == "Background update · Merged. Next one started.")
        );

        window.click("folded-bg-update-1", cx);
        window.render_frame(cx);
        assert!(!is_folded(window));
        window.click("collapse-bg-update-1", cx);
        window.render_frame(cx);
        assert!(is_folded(window));

        view.update(cx, |v, cx| v.set_fold_old_background_updates(false, cx));
        window.render_frame(cx);
        assert!(!is_folded(window));
        assert!(window.try_find("collapse-bg-update-1").is_none());
        view.update(cx, |v, cx| v.set_fold_old_background_updates(true, cx));
        window.render_frame(cx);
        assert!(is_folded(window));

        window.click("folded-bg-update-1", cx);
        window.render_frame(cx);
        assert!(!is_folded(window));
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "other-chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(is_folded(window), "a chat switch forgets opened updates");
    })
    .unwrap();
}

#[gpui_kit::test]
fn find_and_keyboard_focus_open_a_folded_update(cx: &mut TestAppContext) {
    let (handle, view) = open_chat(update_messages(), cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            let messages = v.history.messages.clone();
            v.chat_state.open_find(&messages, false);
            v.chat_state.update_find_query("second line", &messages, false);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!is_folded(window), "a find hit is readable");
        view.update(cx, |v, cx| {
            v.chat_state.close_find();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(is_folded(window));

        view.update(cx, |v, cx| {
            v.chat_state.focused_message_idx = Some(1);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!is_folded(window), "the focused message is readable");
        view.update(cx, |v, cx| {
            v.chat_state.focused_message_idx = None;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(is_folded(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn right_click_copy_on_a_folded_update_copies_the_full_reply(cx: &mut TestAppContext) {
    let (handle, _view) = open_chat(update_messages(), cx);
    cx.update_window(handle, |_, window, cx| {
        window.right_click("folded-bg-update-1", cx);
        window.render_frame(cx);
        assert!(window.find("message-context-menu").visible());
        window.click("message-action-0", cx);
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("**Merged.** Next one started.\nSecond line.".into())
        );
        assert!(is_folded(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_reply_with_selected_text_stays_open_when_a_newer_one_arrives(cx: &mut TestAppContext) {
    let mut messages = update_messages();
    let newer = messages.split_off(2);
    messages[1].text = "Merged and released.".into();
    let (handle, view) = open_chat(messages, cx);
    cx.update_window(handle, |_, window, cx| {
        select_chat_line(window, cx, "Merged and released.");
        view.update(cx, |v, cx| {
            v.history.messages.extend(newer);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!is_folded(window));
        assert!(window.find("collapse-bg-update-1").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pressing_on_a_focus_opened_update_keeps_it_open(cx: &mut TestAppContext) {
    let (handle, view) = open_chat(update_messages(), cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.chat_state.focused_message_idx = Some(1);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("msg-bubble-3", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).chat_state.focused_message_idx, None);
        assert!(!is_folded(window), "text must not move under the pointer");
    })
    .unwrap();
}
