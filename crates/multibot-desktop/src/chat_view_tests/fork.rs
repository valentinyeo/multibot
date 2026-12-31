use super::*;
use multibot_core::workspaces::{PinScope, canonical_session_key};
use multibot_proto::{HandoverContext, ServerEvent};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

type View = gpui_kit::Entity<MultibotView>;

fn said(role: MessageRole, text: &str) -> ChatMessage {
    ChatMessage {
        id: text.into(),
        role,
        text: text.into(),
        ..Default::default()
    }
}

/// An open chat whose newest question has no answer yet.
fn open_source_chat(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    View,
    UnboundedReceiver<ClientRequest>,
    SessionSummary,
) {
    let (handle, view) = open_test_chat_window(cx);
    let (tx, rx) = unbounded_channel();
    let source = SessionSummary {
        id: "fork-source".into(),
        agent: AgentKind::Claude,
        title: "Release planning".into(),
        cwd: Some("/repo/multibot".into()),
        source_path: "/tmp/fork-source.jsonl".into(),
        ..Default::default()
    };
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.connection.daemon_tx = Some(tx);
            v.connection.sessions = vec![source.clone()];
            v.selection.selected_session = Some(source.clone());
            v.history.messages = vec![
                said(MessageRole::User, "Which plan?"),
                said(MessageRole::Assistant, "The blue plan."),
                said(MessageRole::User, "Why not red?"),
            ];
            let key = v.session_key_for(&source);
            v.chat_state.composer_options.insert(
                key,
                SessionOptions {
                    model: Some("sonnet".into()),
                    ..Default::default()
                },
            );
            v.sync_sessions_to_shared(cx);
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    (handle, view, rx, source)
}

/// The title of every fork requested so far. Panics if the chat itself was touched.
fn requested_forks(
    rx: &mut UnboundedReceiver<ClientRequest>,
    source: &SessionSummary,
) -> Vec<Option<String>> {
    let expected_context = HandoverContext::from_messages(&[
        said(MessageRole::User, "Which plan?"),
        said(MessageRole::Assistant, "The blue plan."),
    ]);
    let mut titles = Vec::new();
    while let Ok(request) = rx.try_recv() {
        match request {
            ClientRequest::ForkSession {
                session,
                context,
                title,
                options,
            } => {
                assert_eq!(session.id, source.id);
                assert_eq!(session.title, source.title);
                assert_eq!(context, expected_context);
                assert_eq!(options.unwrap().model.as_deref(), Some("sonnet"));
                titles.push(title);
            }
            ClientRequest::SendPrompt { .. }
            | ClientRequest::SteerSession { .. }
            | ClientRequest::SwitchHarness { .. }
            | ClientRequest::ArchiveSession { .. }
            | ClientRequest::UnarchiveSession { .. } => {
                panic!("a fork must not touch its source: {request:?}")
            }
            _ => {}
        }
    }
    titles
}

fn send(view: &View, text: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    view.update(cx, |v, cx| {
        v.inputs
            .prompt_input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        v.send_current_prompt(window, cx);
    });
}

#[gpui_kit::test]
fn typing_fork_asks_for_a_fork_instead_of_sending_a_prompt(cx: &mut TestAppContext) {
    let (handle, view, mut rx, source) = open_source_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        send(&view, "/fork", window, cx);
        send(&view, "/fork Try Sonnet", window, cx);
        assert_eq!(
            requested_forks(&mut rx, &source),
            [None, Some("Try Sonnet".to_string())]
        );
        view.read_with(cx, |v, cx| {
            assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), "");
            assert_eq!(v.history.messages.len(), 3);
            assert_eq!(v.selection.selected_session.as_ref(), Some(&source));
        });

        drop(rx);
        send(&view, "/fork Offline", window, cx);
        view.read_with(cx, |v, cx| {
            assert_eq!(
                v.inputs.prompt_input.read(cx).value().as_ref(),
                "/fork Offline"
            );
            assert_eq!(
                v.notice.as_deref(),
                Some("Reconnect before forking this chat.")
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_k_fork_chat_asks_for_the_same_fork(cx: &mut TestAppContext) {
    let (handle, view, mut rx, source) = open_source_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-k", cx);
        window.input("Fork chat", cx);
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(requested_forks(&mut rx, &source), [None::<String>]);

        let offered = |v: &MultibotView| {
            v.build_palette_command_catalog(0)
                .iter()
                .any(|command| command.id == "pal-cmd-fork-chat")
        };
        assert!(offered(view.read(cx)));
        view.update(cx, |v, _| {
            v.selection.selected_session = Some(SessionSummary {
                agent: AgentKind::Shell,
                ..source.clone()
            });
            assert!(!offered(v));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_new_fork_opens_only_where_it_was_asked_for(cx: &mut TestAppContext) {
    let (handle, view, _rx, source) = open_source_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        let (host, source_key, workspace_id) = view.update(cx, |v, cx| {
            let host = v.active_session_host().to_string();
            let key = v.session_key_for(&source);
            let store = &mut v.sidebar_state.workspace_store;
            let workspace_id = store.create_workspace("Launch", None).unwrap().id;
            store.assign_session_workspace(&key, &workspace_id);
            store.toggle_pin(&key, PinScope::Workspace);
            v.sync_workspace_to_shared(cx);
            (host, key, workspace_id)
        });
        let source_meta = |v: &MultibotView| {
            let store = &v.sidebar_state.workspace_store;
            store.session_meta.get(&source_key).cloned()
        };
        let meta_before = source_meta(view.read(cx));
        let forked = |id: &str| ServerEvent::SessionForked {
            source_id: source.id.clone(),
            session: SessionSummary {
                id: id.into(),
                title: "Release planning (fork)".into(),
                source_path: format!("/tmp/{id}.jsonl"),
                ..source.clone()
            },
        };

        // Another window asked for this one.
        view.update(cx, |v, cx| {
            v.handle_daemon_server_event(forked("elsewhere"), cx);
            assert_eq!(v.selection.selected_session.as_ref(), Some(&source));
        });

        send(&view, "/fork", window, cx);
        view.update(cx, |v, cx| v.handle_daemon_server_event(forked("mine"), cx));
        window.render_frame(cx);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.selection.selected_session.as_ref().unwrap().id, "mine");
            assert!(v.history.messages.is_empty());
            assert!(
                v.inputs
                    .prompt_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert_eq!(
                v.notice.as_deref(),
                Some("Forked chat — original session untouched.")
            );
            for id in ["elsewhere", "mine"] {
                let key = canonical_session_key(&host, source.agent, id);
                let store = &v.sidebar_state.workspace_store;
                assert_eq!(store.effective_workspace_id(&key), workspace_id, "{id}");
                assert!(!store.is_pinned(&key, PinScope::Workspace), "{id}");
                assert_eq!(
                    v.chat_state.composer_options[&key].model.as_deref(),
                    Some("sonnet"),
                    "{id}"
                );
                assert!(v.connection.sessions.iter().any(|s| s.id == id), "{id}");
            }
            assert!(v.connection.sessions.contains(&source));
            assert_eq!(source_meta(v), meta_before);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_refused_fork_never_opens_a_later_one(cx: &mut TestAppContext) {
    let (handle, view, _rx, source) = open_source_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        for code in ["fork_session_failed", "bad_request"] {
            send(&view, "/fork", window, cx);
            view.update(cx, |v, cx| {
                assert!(v.chat_state.pending_fork.is_some());
                v.handle_daemon_server_event(
                    ServerEvent::Error {
                        code: code.into(),
                        message: "refused".into(),
                    },
                    cx,
                );
                assert!(v.chat_state.pending_fork.is_none(), "{code}");
                assert_eq!(v.selection.selected_session.as_ref(), Some(&source));
            });
        }
    })
    .unwrap();
}
