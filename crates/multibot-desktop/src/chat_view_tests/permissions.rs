use super::*;
use multibot_proto::{PermissionDecision, PermissionPrompt, ServerEvent};

fn prompt(can_allow_for_session: bool) -> PermissionPrompt {
    PermissionPrompt {
        session_id: "approval-chat".into(),
        request_id: "r1".into(),
        agent: AgentKind::Claude,
        tool_name: "Bash".into(),
        summary: "gh pr merge 42 --squash".into(),
        detail: Some("Only merge the requested branch".into()),
        reason: Some("Confirm merge".into()),
        can_allow_for_session,
        created_at_ms: 123,
    }
}

fn setup(
    view: &gpui_kit::Entity<MultibotView>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> tokio::sync::mpsc::UnboundedReceiver<ClientRequest> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    view.update(cx, |v, cx| {
        let session = SessionSummary {
            id: "approval-chat".into(),
            title: "Approval chat".into(),
            ..Default::default()
        };
        v.connection.connected_host = Some("local".into());
        v.connection.daemon_tx = Some(tx);
        v.connection.sessions = vec![session.clone()];
        v.selection.selected_session = Some(session);
        v.selection.selected_session_host = Some("local".into());
        v.sync_sessions_to_shared(cx);
        v.handle_daemon_server_event(
            ServerEvent::PermissionRequest {
                prompt: prompt(true),
            },
            cx,
        );
        v.inputs
            .prompt_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    });
    rx
}

fn response(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientRequest>) -> PermissionDecision {
    while let Ok(request) = rx.try_recv() {
        if let ClientRequest::RespondPermission {
            session_id,
            request_id,
            decision,
        } = request
        {
            assert_eq!(session_id, "approval-chat");
            assert_eq!(request_id, "r1");
            return decision;
        }
    }
    panic!("missing approval response");
}

#[gpui_kit::test]
fn permission_card_renders_clicks_and_resolves(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut rx = setup(&view, window, cx);
        window.render_frame(cx);
        assert!(window.find("permission-card").visible());
        let texts = gpui_kit::base::test_support::texts(window);
        for label in ["Approval needed", "gh pr merge 42 --squash"] {
            assert!(texts.iter().any(|t| t.text() == label), "missing {label}");
        }
        for (id, label) in [
            ("permission-allow-once", "Allow once"),
            ("permission-allow-session", "Allow for session"),
            ("permission-deny", "Deny"),
        ] {
            let button = window.find(id);
            assert!(button.visible());
            assert_eq!(button.label(), Some(label));
        }
        assert!(
            window
                .find("sidebar-approval-local:claude:approval-chat")
                .visible()
        );
        assert!(view.read(cx).connection.sessions[0].waiting_for_permission);
        window.click("permission-allow-once", cx);
        assert_eq!(response(&mut rx), PermissionDecision::AllowOnce);
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PermissionResolved {
                    session_id: "approval-chat".into(),
                    request_id: "r1".into(),
                },
                cx,
            )
        });
        window.render_frame(cx);
        assert!(window.try_find("permission-card").is_none());
        assert!(!view.read(cx).connection.sessions[0].waiting_for_permission);
    })
    .unwrap();
}

#[gpui_kit::test]
fn permission_card_shortcuts_preserve_composer_and_modal_priority(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut rx = setup(&view, window, cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.set_value("unsent draft", window, cx))
        });
        window.press("alt-y", cx);
        assert_eq!(response(&mut rx), PermissionDecision::AllowOnce);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "unsent draft"
        );
        view.update(cx, |v, cx| {
            v.active_modal = ActiveModal::Shortcuts;
            cx.notify();
        });
        window.render_frame(cx);
        window.press("escape", cx);
        while let Ok(request) = rx.try_recv() {
            assert!(!matches!(request, ClientRequest::RespondPermission { .. }));
        }
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        window.press("escape", cx);
        assert_eq!(
            response(&mut rx),
            PermissionDecision::Deny { message: None }
        );
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "unsent draft"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn permission_card_session_allow_and_deny_note(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut rx = setup(&view, window, cx);
        window.render_frame(cx);
        window.click("permission-allow-session", cx);
        assert_eq!(response(&mut rx), PermissionDecision::AllowForSession);
        window.click("permission-deny-note", cx);
        window.input("Wrong branch", cx);
        window.click("permission-deny", cx);
        assert_eq!(
            response(&mut rx),
            PermissionDecision::Deny {
                message: Some("Wrong branch".into())
            }
        );
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PermissionRequest {
                    prompt: prompt(false),
                },
                cx,
            )
        });
        window.render_frame(cx);
        assert!(window.try_find("permission-allow-session").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn permission_cards_share_windows_and_isolate_hosts(cx: &mut TestAppContext) {
    let (a, first) = open_test_chat_window(cx);
    let (b, second) = open_test_chat_window(cx);
    cx.update_window(a, |_, window, cx| {
        let _rx = setup(&first, window, cx);
        let mut remote = prompt(true);
        remote.request_id = "remote-request".into();
        cx.global_mut::<SharedAppStore>()
            .apply_permission_event("remote", &ServerEvent::PermissionRequest { prompt: remote });
    })
    .unwrap();
    cx.update_window(b, |_, window, cx| {
        second.update(cx, |v, cx| {
            v.sync_from_shared_store(cx);
            v.selection.selected_session = Some(SessionSummary {
                id: "approval-chat".into(),
                ..Default::default()
            });
            v.selection.selected_session_host = Some("local".into());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("permission-card").visible());
        second.update(cx, |v, cx| {
            v.handle_daemon_server_event(
                ServerEvent::PermissionResolved {
                    session_id: "approval-chat".into(),
                    request_id: "r1".into(),
                },
                cx,
            )
        });
        window.render_frame(cx);
        assert!(window.try_find("permission-card").is_none());
        assert_eq!(cx.global::<SharedAppStore>().pending_permissions.len(), 1);
    })
    .unwrap();
    cx.update_window(a, |_, window, cx| {
        first.update(cx, |v, cx| v.sync_from_shared_store(cx));
        window.render_frame(cx);
        assert!(window.try_find("permission-card").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn permission_card_enter_sends_composer_without_approving(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let mut rx = setup(&view, window, cx);
        window.render_frame(cx);
        window.input("Keep this message", cx);
        window.press("enter", cx);
        let mut sent = false;
        while let Ok(request) = rx.try_recv() {
            assert!(!matches!(request, ClientRequest::RespondPermission { .. }));
            if let ClientRequest::SendPrompt { text, .. } = request {
                assert_eq!(text, "Keep this message");
                sent = true;
            }
        }
        assert!(sent);
        window.render_frame(cx);
        assert!(window.find("permission-card").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn permission_card_huge_command_stays_bounded(cx: &mut TestAppContext) {
    let (handle, view) = open_test_chat_window(cx);
    cx.update_window(handle, |_, window, cx| {
        let _rx = setup(&view, window, cx);
        view.update(cx, |v, cx| {
            let mut huge = prompt(true);
            huge.summary = "echo line\n".repeat(5000);
            huge.detail = Some("very long detail\n".repeat(5000));
            v.handle_daemon_server_event(ServerEvent::PermissionRequest { prompt: huge }, cx);
        });
        window.render_frame(cx);
        let card = window.find("permission-card");
        let allow = window.find("permission-allow-once");
        assert!(card.bounds().size.height < px(350.0));
        assert!(allow.visible());
        assert!(allow.bounds().bottom() <= card.bounds().bottom());
    })
    .unwrap();
}
