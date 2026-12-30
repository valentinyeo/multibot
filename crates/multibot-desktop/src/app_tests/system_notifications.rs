use super::*;
use gpui_kit::{SystemNotificationResponse, VisualTestContext};
use multibot_proto::{EscalationSignal, PermissionPrompt, TurnOrigin};

const HOST: &str = "host-a";

struct Desk {
    handle: gpui_kit::AnyWindowHandle,
    view: Entity<MultibotView>,
    runtime: Arc<tokio::runtime::Runtime>,
    _requests: mpsc::UnboundedReceiver<ClientRequest>,
    _shutdown: oneshot::Receiver<()>,
}

impl Desk {
    /// One unfocused window on a connected host that has not listed its chats yet.
    fn new(cx: &mut TestAppContext) -> Self {
        let (handle, view) = open_test_view_with_entity(cx);
        let (runtime, (_requests, _shutdown)) = cx.update(|cx| {
            cx.set_app_identity("Multibot.Test", "Multibot");
            crate::system_notifications::install_response_handler(cx);
            (view.read(cx).runtime.clone(), install_test_host(cx, HOST))
        });
        Self {
            handle,
            view,
            runtime,
            _requests,
            _shutdown,
        }
    }

    /// Like `new`, with the chats `one` and `two` listed and `one` open.
    fn with_chats(cx: &mut TestAppContext) -> Self {
        let desk = Self::new(cx);
        desk.send(
            ServerEvent::Sessions {
                sessions: vec![chat("one"), chat("two")],
            },
            cx,
        );
        desk.open("one", cx);
        desk
    }

    fn bridge(&self, event: UiBridgeEvent, cx: &mut TestAppContext) {
        cx.update(|cx| {
            MultibotView::apply_host_bridge_event_to_app(HOST, 1, event, &self.runtime, cx)
        });
        cx.run_until_parked();
    }

    fn send(&self, event: ServerEvent, cx: &mut TestAppContext) {
        self.bridge(UiBridgeEvent::Server(event), cx);
    }

    fn update(&self, session: SessionSummary, cx: &mut TestAppContext) {
        self.send(ServerEvent::SessionUpdated { session }, cx);
    }

    fn open(&self, id: &str, cx: &mut TestAppContext) {
        cx.update(|cx| {
            self.view.update(cx, |view, cx| {
                view.open_session_key_with_tracking(&key(id), false, cx)
            })
        });
        cx.run_until_parked();
    }

    fn focus(&self, cx: &mut TestAppContext) {
        cx.update_window(self.handle, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
    }

    fn unfocus(&self, cx: &mut TestAppContext) {
        VisualTestContext::from_window(self.handle, cx).deactivate_window();
    }
}

fn key(id: &str) -> String {
    canonical_session_key(HOST, AgentKind::Claude, id)
}

fn chat(id: &str) -> SessionSummary {
    make_session(id, AgentKind::Claude, &format!("Chat {id}"), false)
}

fn notifying(id: &str, turn: &str) -> SessionSummary {
    SessionSummary {
        escalation: Some(EscalationSignal::Notify),
        last_assistant_id: Some(turn.into()),
        last_assistant_preview: Some("[notify] **CI** is red".into()),
        ..chat(id)
    }
}

fn request(id: &str, request_id: &str) -> ServerEvent {
    ServerEvent::PermissionRequest {
        prompt: PermissionPrompt {
            session_id: id.into(),
            request_id: request_id.into(),
            agent: AgentKind::Claude,
            tool_name: "Bash".into(),
            summary: "git push".into(),
            detail: None,
            reason: None,
            can_allow_for_session: false,
            created_at_ms: 0,
        },
    }
}

fn resolved(id: &str, request_id: &str) -> ServerEvent {
    ServerEvent::PermissionResolved {
        session_id: id.into(),
        request_id: request_id.into(),
    }
}

/// `(title, body)` of everything ever posted.
fn shown(cx: &TestAppContext) -> Vec<(String, String)> {
    cx.shown_system_notifications()
        .into_iter()
        .map(|n| (n.title.to_string(), n.body.to_string()))
        .collect()
}

#[gpui_kit::test]
fn first_list_after_a_connect_is_quiet_and_each_new_turn_notifies_once(cx: &mut TestAppContext) {
    let desk = Desk::new(cx);
    let waiting = SessionSummary {
        waiting_for_permission: true,
        ..chat("two")
    };
    let list = |first: SessionSummary| ServerEvent::Sessions {
        sessions: vec![first, waiting.clone()],
    };
    desk.send(list(notifying("one", "old")), cx);
    // The daemon repeats open approvals after the list.
    desk.send(request("two", "a"), cx);
    desk.send(request("two", "b"), cx);
    desk.update(notifying("one", "old"), cx);
    assert!(shown(cx).is_empty());

    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store
            .workspace_store
            .apply_session_rename(&key("one"), "Nightly build");
        store.bump_revision();
    });
    cx.run_until_parked();
    desk.update(notifying("one", "new"), cx);
    let expected = [("Nightly build".to_string(), "CI is red".to_string())];
    assert_eq!(shown(cx), expected);

    // Telemetry ticks and directory refreshes repeat the same turn.
    desk.update(
        SessionSummary {
            updated_at_ms: 1_700_000_999_000,
            last_assistant_ms: Some(1_700_000_999_000),
            ..notifying("one", "new")
        },
        cx,
    );
    desk.send(list(notifying("one", "new")), cx);
    assert_eq!(shown(cx), expected);

    // A refresh can be the first to carry a new turn.
    desk.send(list(notifying("one", "newer")), cx);
    assert_eq!(shown(cx).len(), 2);

    let (req_tx, _req_rx) = mpsc::unbounded_channel();
    desk.bridge(
        UiBridgeEvent::Connected {
            host_label: HOST.into(),
            req_tx,
        },
        cx,
    );
    desk.send(list(notifying("one", "while-away")), cx);
    assert_eq!(shown(cx).len(), 2, "a reconnect repeats nothing");
}

#[gpui_kit::test]
fn quiet_turns_working_agents_and_muted_chats_do_not_notify(cx: &mut TestAppContext) {
    let desk = Desk::with_chats(cx);
    desk.update(
        SessionSummary {
            escalation: Some(EscalationSignal::Silent),
            ..notifying("two", "silent")
        },
        cx,
    );
    desk.update(
        SessionSummary {
            escalation: None,
            last_turn_origin: TurnOrigin::Background,
            ..notifying("two", "background")
        },
        cx,
    );
    desk.update(
        SessionSummary {
            working: true,
            ..notifying("two", "turn")
        },
        cx,
    );
    assert!(shown(cx).is_empty());
    desk.update(notifying("two", "turn"), cx);
    assert_eq!(shown(cx).len(), 1, "the finished turn notifies");

    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        store.workspace_store.toggle_inbox_excluded(&key("two"));
        store.bump_revision();
    });
    cx.run_until_parked();
    desk.update(notifying("two", "muted"), cx);
    desk.send(request("two", "a"), cx);
    assert_eq!(shown(cx).len(), 1);
}

#[gpui_kit::test]
fn only_the_chat_in_the_focused_window_stays_quiet(cx: &mut TestAppContext) {
    let desk = Desk::with_chats(cx);
    desk.focus(cx);
    desk.update(notifying("one", "seen"), cx);
    desk.send(request("one", "seen"), cx);
    desk.send(resolved("one", "seen"), cx);
    assert!(shown(cx).is_empty());
    desk.update(notifying("two", "elsewhere"), cx);
    assert_eq!(shown(cx).len(), 1);

    // Settings cover the chat, so it is not being read.
    cx.update(|cx| {
        desk.view.update(cx, |view, cx| {
            view.set_main_surface(MainSurface::Settings);
            cx.notify();
        })
    });
    cx.run_until_parked();
    desk.update(notifying("one", "covered"), cx);
    assert_eq!(shown(cx).len(), 2);
}

#[gpui_kit::test]
fn an_open_chat_in_the_background_keeps_its_notification_until_focus(cx: &mut TestAppContext) {
    let desk = Desk::with_chats(cx);
    desk.focus(cx);
    desk.unfocus(cx);
    desk.update(notifying("one", "away"), cx);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    desk.focus(cx);
    assert!(cx.delivered_system_notifications().is_empty());
}

#[gpui_kit::test]
fn opening_a_chat_dismisses_its_notification(cx: &mut TestAppContext) {
    let desk = Desk::with_chats(cx);
    desk.focus(cx);
    desk.update(notifying("two", "turn"), cx);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    desk.open("two", cx);
    assert!(cx.delivered_system_notifications().is_empty());
}

#[gpui_kit::test]
fn archiving_a_chat_dismisses_its_notification(cx: &mut TestAppContext) {
    let desk = Desk::with_chats(cx);
    desk.update(notifying("two", "turn"), cx);
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    desk.send(
        ServerEvent::SessionArchived {
            session_id: "two".into(),
            archived: true,
        },
        cx,
    );
    assert!(cx.delivered_system_notifications().is_empty());
}

#[gpui_kit::test]
fn an_approval_notifies_once_and_its_answer_clears_it(cx: &mut TestAppContext) {
    let desk = Desk::with_chats(cx);
    desk.send(request("two", "a"), cx);
    desk.send(request("two", "a"), cx);
    // A summary built before the request must not end the wait.
    desk.update(chat("two"), cx);
    desk.send(request("two", "a"), cx);
    assert_eq!(
        shown(cx),
        [(
            "Chat two".to_string(),
            "Approval needed: git push".to_string()
        )]
    );
    desk.send(resolved("two", "a"), cx);
    assert!(cx.delivered_system_notifications().is_empty());

    // Some daemons only flag the session.
    let waiting = SessionSummary {
        waiting_for_permission: true,
        ..chat("two")
    };
    desk.update(waiting.clone(), cx);
    desk.update(waiting, cx);
    assert_eq!(shown(cx).len(), 2);
    assert_eq!(shown(cx)[1].1, "Approval needed");
    desk.update(chat("two"), cx);
    assert!(cx.delivered_system_notifications().is_empty());

    desk.send(request("two", "b"), cx);
    desk.update(notifying("two", "turn"), cx);
    desk.send(resolved("two", "b"), cx);
    assert_eq!(
        cx.delivered_system_notifications().len(),
        1,
        "the answer leaves a newer notify alert alone"
    );
}

#[gpui_kit::test]
fn clicking_a_notification_opens_its_chat(cx: &mut TestAppContext) {
    let desk = Desk::with_chats(cx);
    cx.update(|cx| {
        desk.view.update(cx, |view, cx| {
            view.set_main_surface(MainSurface::Settings);
            cx.notify();
        })
    });
    cx.run_until_parked();
    desk.update(notifying("two", "turn"), cx);
    let tag = cx.delivered_system_notifications()[0].tag.clone();
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag,
        action_id: None,
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let view = desk.view.read(cx);
        assert_eq!(view.main_surface, MainSurface::Chat);
        assert_eq!(view.viewed_session_key(), Some(key("two")));
        assert_eq!(cx.active_window(), Some(desk.handle));
    });
    assert!(cx.delivered_system_notifications().is_empty());
}
