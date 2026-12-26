use super::*;
use crate::chat_view::incoming::IncomingKind;

const FOOTER: &str = "[Multibot cross-session depth 3/4; do not auto-reply without useful new information. Reply via `\"$MULTIBOT_BIN\" sessions send 9ca9 \"<message>\"` (list sessions with `\"$MULTIBOT_BIN\" sessions list`).]";

#[test]
fn cross_session_envelope_drops_uuid_and_footer() {
    let text = format!(
        "[Message from Multi Bot Desktop (9ca9d1e2-0000-4000-8000-000000000000)]: Hello\n{FOOTER}"
    );
    let incoming = classify_incoming(&text).unwrap();
    assert_eq!(incoming.kind, IncomingKind::CrossSession);
    assert_eq!(incoming.label, "From Multi Bot Desktop");
    assert_eq!(incoming.preview, "Hello");
    assert_eq!(incoming.body, "Hello");
}

#[test]
fn cli_envelopes_are_labelled_by_their_body() {
    let worker = format!(
        "[Message from CLI]: [worker-done] VSTA-396 finished (exit=0)\nbranch=feat/x pr=https://github.com/o/r/pull/7\n{FOOTER}"
    );
    let incoming = classify_incoming(&worker).unwrap();
    assert_eq!(
        (incoming.kind, incoming.label.as_str()),
        (IncomingKind::Worker, "Worker")
    );
    assert_eq!(
        incoming.preview,
        "VSTA-396 finished (exit=0) branch=feat/x pr=https://github.com/o/r/pull/7"
    );
    assert!(incoming.body.starts_with("[worker-done] VSTA-396"));
    assert!(!incoming.body.contains("cross-session depth"));

    for (text, kind, label) in [
        (
            "[Message from CLI]: [WORKER ALERT — FAILED/NO PR] fix-x rc=1",
            IncomingKind::Worker,
            "Worker alert",
        ),
        (
            "[Message from CLI]: [ci-done] CI passed",
            IncomingKind::Ci,
            "CI",
        ),
        (
            "[Message from CLI]: Work the Vstack board (13556): pick the next ticket",
            IncomingKind::BoardCheck,
            "Board check",
        ),
        (
            "[Message from CLI]: Work Hypertask Board 15 now",
            IncomingKind::BoardCheck,
            "Board check",
        ),
        (
            "[Message from CLI]: Literal $text; no shell expansion",
            IncomingKind::Cli,
            "CLI",
        ),
    ] {
        let incoming = classify_incoming(text).unwrap();
        assert_eq!((incoming.kind, incoming.label.as_str()), (kind, label), "{text}");
    }
}

#[test]
fn unwrapped_automation_tags_are_detected() {
    for (text, kind, label, preview) in [
        (
            "[Worker done] fix-x rc=0 branch=b pr=https://x",
            IncomingKind::Worker,
            "Worker",
            "fix-x rc=0 branch=b pr=https://x",
        ),
        (
            " [WORKER ALERT — FAILED] check logs",
            IncomingKind::Worker,
            "Worker alert",
            "check logs",
        ),
        (
            "[release-done] published v0.1.9",
            IncomingKind::Ci,
            "CI",
            "published v0.1.9",
        ),
        (
            "[Multibot heartbeat] check progress",
            IncomingKind::System,
            "Heartbeat",
            "check progress",
        ),
        (
            "[Multibot proactive] Scheduled check-in for this chat, running every 1h.",
            IncomingKind::System,
            "Proactive",
            "Scheduled check-in for this chat, running every 1h.",
        ),
    ] {
        let incoming = classify_incoming(text).unwrap();
        assert_eq!(
            (incoming.kind, incoming.label.as_str(), incoming.preview.as_str()),
            (kind, label, preview),
            "{text}"
        );
    }
}

#[test]
fn human_messages_are_never_classified() {
    for text in [
        "yes go ahead",
        "Explain [Worker done] markers",
        "> quoted line\n\nreply",
        "Work the board yourself please",
        "mention [Multibot cross-session depth] inline",
        "[link](https://example.com) and more",
        "",
    ] {
        assert_eq!(classify_incoming(text), None, "{text:?}");
    }
}

#[test]
fn preview_is_one_trimmed_line_of_at_most_90_chars() {
    let long = format!("[Message from CLI]: {}", "word ".repeat(60));
    let preview = classify_incoming(&long).unwrap().preview;
    assert!(preview.chars().count() <= 90, "{preview}");
    assert!(preview.ends_with("word…"), "{preview}");
    assert!(!preview.contains('\n'));
}

fn painted(window: &Window) -> Vec<String> {
    gpui_kit::base::test_support::texts(window)
        .iter()
        .map(|t| t.text().to_string())
        .collect()
}

#[gpui_kit::test]
fn incoming_cli_message_starts_collapsed_and_expands_on_click(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.selection.selected_session = Some(SessionSummary {
                id: "incoming-chat".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            });
            v.history.messages = vec![
                ChatMessage {
                    id: "human".into(),
                    role: MessageRole::User,
                    text: "yes go ahead".into(),
                    ..Default::default()
                },
                ChatMessage {
                    id: "cli".into(),
                    role: MessageRole::User,
                    text: format!(
                        "[Message from CLI]: [worker-done] VSTA-396 finished (exit=0)\n\n{}\n\nFull worker report here\n{FOOTER}",
                        "Long build log line. ".repeat(6)
                    ),
                    ..Default::default()
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);

        assert!(window.find("msg-bubble-0").visible());
        assert!(window.try_find("msg-bubble-1").is_none());
        assert_eq!(window.find("incoming-msg-toggle-1").expanded(), Some(false));
        assert!(window.try_find("incoming-msg-body-1").is_none());
        assert!(window.try_find("incoming-msg-toggle-0").is_none());
        let collapsed = painted(window);
        assert!(collapsed.iter().any(|t| t == "Worker"), "{collapsed:?}");
        assert!(!collapsed.iter().any(|t| t.contains("cross-session depth")));
        assert!(!collapsed.iter().any(|t| t.contains("Full worker report")));

        window.click("incoming-msg-toggle-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("incoming-msg-toggle-1").expanded(), Some(true));
        assert!(window.find("incoming-msg-body-1").visible());
        let expanded = painted(window);
        assert!(
            expanded.iter().any(|t| t.contains("Full worker report here")),
            "{expanded:?}"
        );
        assert!(!expanded.iter().any(|t| t.contains("cross-session depth")));
        assert!(!expanded.iter().any(|t| t.contains("[Message from CLI]")));

        window.click("incoming-msg-toggle-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("incoming-msg-toggle-1").expanded(), Some(false));
        assert!(window.try_find("incoming-msg-body-1").is_none());
    })
    .unwrap();
}
