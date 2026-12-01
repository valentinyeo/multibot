use super::*;
use multibot_proto::{EscalationSignal, ServerEvent};

#[gpui_kit::test]
fn blocked_session_banner_shows_reason_and_clears_after_resume(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let reason = "Paused after 2 auth/quota failures: login expired or invalid";
        let session = SessionSummary {
            id: "blocked-chat".into(),
            title: "Blocked chat".into(),
            blocked_reason: Some(reason.into()),
            needs_attention: true,
            escalation: Some(EscalationSignal::Notify),
            ..Default::default()
        };
        view.update(cx, |v, cx| {
            v.connection.connected_host = Some("local".into());
            v.connection.sessions = vec![session.clone()];
            v.selection.selected_session = Some(session.clone());
            v.selection.selected_session_host = Some("local".into());
            v.sync_sessions_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("auth-quota-blocked-banner").visible());
        let texts = gpui_kit::base::test_support::texts(window);
        for label in [
            reason,
            "Fix login or quota, then send a new message to resume retries.",
        ] {
            assert!(texts.iter().any(|t| t.text() == label), "missing {label}");
        }
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::SessionUpdated {
                    session: SessionSummary {
                        blocked_reason: None,
                        needs_attention: false,
                        escalation: None,
                        ..session
                    },
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("auth-quota-blocked-banner").is_none());
    })
    .unwrap();
}
