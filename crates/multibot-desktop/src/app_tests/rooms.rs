use super::*;
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, PinScope, room_session_key,
};
use multibot_proto::{RoomMember, RoomMessage, RoomSenderKind, RoomSummary};

const HOST: &str = "vps";
const ROOM: &str = "room-1";
/// The member-count chip inside the room's sidebar row; clicking it opens the row.
const ROOM_ROW: &str = "sidebar-room-count-room-1";

fn member(session_id: &str, alias: &str, display_name: &str, agent: AgentKind) -> RoomMember {
    RoomMember {
        session_id: session_id.into(),
        alias: alias.into(),
        display_name: display_name.into(),
        agent,
    }
}

fn sample_room() -> RoomSummary {
    RoomSummary {
        id: ROOM.into(),
        name: "Launch crew".into(),
        members: vec![
            member("bot-a", "planner", "Planner", AgentKind::Claude),
            member("bot-b", "coder", "Coder", AgentKind::Codex),
        ],
        updated_at_ms: 1_700_000_000_000,
        last_preview: None,
        message_count: 0,
    }
}

fn room_message(
    id: &str,
    seq: u64,
    sender: Option<(&str, &str, AgentKind)>,
    text: &str,
) -> RoomMessage {
    RoomMessage {
        id: id.into(),
        room_id: ROOM.into(),
        seq,
        sender_kind: if sender.is_some() {
            RoomSenderKind::Agent
        } else {
            RoomSenderKind::Human
        },
        sender_session_id: sender.map(|(session, _, _)| session.to_string()),
        sender_name: sender.map_or_else(|| "You".to_string(), |(_, name, _)| name.to_string()),
        sender_agent: sender.map(|(_, _, agent)| agent),
        text: text.into(),
        targets: Vec::new(),
        timestamp_ms: 1_700_000_000_000 + seq,
    }
}

/// Feeds an event through the production App-scope path (store + broadcast to every window).
fn push(cx: &mut TestAppContext, rt: &Arc<tokio::runtime::Runtime>, event: ServerEvent) {
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(HOST, 1, UiBridgeEvent::Server(event), rt, cx);
    });
    cx.run_until_parked();
}

fn drain(rx: &mut mpsc::UnboundedReceiver<ClientRequest>) -> Vec<ClientRequest> {
    let mut out = Vec::new();
    while let Ok(request) = rx.try_recv() {
        out.push(request);
    }
    out
}

fn text_inside(window: &gpui_kit::Window, id: &'static str, needle: &str) -> bool {
    let path = window.find(id).path().to_vec();
    gpui_kit::base::test_support::texts(window)
        .iter()
        .any(|t| t.visible() && t.path().starts_with(&path) && t.text() == needle)
}

type Setup = (
    gpui_kit::AnyWindowHandle,
    Entity<MultibotView>,
    Arc<tokio::runtime::Runtime>,
    mpsc::UnboundedReceiver<ClientRequest>,
    oneshot::Receiver<()>,
);

fn setup(cx: &mut TestAppContext) -> Setup {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (rx, shutdown) = cx.update(|cx| install_test_host(cx, HOST));
    cx.run_until_parked();
    (handle, view, rt, rx, shutdown)
}

fn open_sample_room(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    rt: &Arc<tokio::runtime::Runtime>,
    rx: &mut mpsc::UnboundedReceiver<ClientRequest>,
) {
    push(
        cx,
        rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(ROOM_ROW, cx);
        window.render_frame(cx);
    })
    .unwrap();
    let requests = drain(rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::GetRoomHistory { room_id, .. } if room_id == ROOM
        )),
        "opening a room asks for its history: {requests:?}"
    );
    push(
        cx,
        rt,
        ServerEvent::RoomHistory {
            room_id: ROOM.into(),
            messages: vec![
                room_message("m1", 1, None, "Plan the launch"),
                room_message(
                    "m2",
                    2,
                    Some(("bot-a", "Planner", AgentKind::Claude)),
                    "Three steps.",
                ),
                room_message(
                    "m3",
                    3,
                    Some(("bot-b", "Coder", AgentKind::Codex)),
                    "On it.",
                ),
            ],
        },
    );
}

/// Re-opens the sample room through its sidebar row after a sender click closed it.
fn reopen_sample_room(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(ROOM_ROW, cx);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn rooms_render_as_plain_sidebar_rows_with_no_rooms_section(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    push(cx, &rt, ServerEvent::Rooms { rooms: Vec::new() });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(ROOM_ROW).is_none());
    })
    .unwrap();

    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    let key = room_session_key(HOST, ROOM);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-rooms").is_none());
        assert!(window.try_find("sidebar-rooms-header").is_none());
        // The room is the only chat, so it is the first Recents row.
        assert!(text_inside(window, "session-0", "Launch crew"));
        assert!(text_inside(window, ROOM_ROW, "2"));
        assert!(window.find(format!("sidebar-icon-{key}")).visible());
        assert!(view.read(cx).rooms.open.is_none());
    })
    .unwrap();

    push(
        cx,
        &rt,
        ServerEvent::RoomDeleted {
            room_id: ROOM.into(),
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(ROOM_ROW).is_none());
        assert!(window.try_find("session-0").is_none());
    })
    .unwrap();
}

/// Bots that live in Hypertask, plus one Multi Bot chat, as the server reports them.
fn hypertask_sessions() -> Vec<SessionSummary> {
    let mut a = make_session("bot-a", AgentKind::Claude, "Planner", false);
    let mut b = make_session("bot-b", AgentKind::Codex, "Coder", false);
    let mut other = make_session("bot-c", AgentKind::Claude, "Desktop", false);
    a.workspace = Some("Hypertask".into());
    b.workspace = Some("Hypertask".into());
    other.workspace = Some("Multi Bot".into());
    vec![a, b, other]
}

fn workspace_id_named(view: &Entity<MultibotView>, name: &str, cx: &gpui_kit::App) -> String {
    view.read(cx)
        .sidebar_state
        .workspace_store
        .workspaces
        .iter()
        .find(|w| w.name == name)
        .map(|w| w.id.clone())
        .unwrap_or_else(|| panic!("workspace {name} exists"))
}

/// A server hint only routes a chat into a workspace that already exists, so a test that needs
/// the split seeds it here.
fn seed_workspaces(view: &Entity<MultibotView>, names: &[&str], cx: &mut TestAppContext) {
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            for name in names {
                v.sidebar_state
                    .workspace_store
                    .create_workspace(name, None)
                    .unwrap();
            }
            v.sync_workspace_to_shared(cx);
        });
    });
}

#[gpui_kit::test]
fn room_of_hypertask_bots_lands_in_hypertask_and_never_in_multi_bot(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    seed_workspaces(&view, &["Hypertask", "Multi Bot"], cx);
    // Rooms arrive before their bots are placed: the room must follow them later.
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: hypertask_sessions(),
        },
    );
    let key = room_session_key(HOST, ROOM);
    for (scope, shown) in [("Hypertask", true), ("Multi Bot", false), ("All", true)] {
        cx.update_window(handle, |_, window, cx| {
            let ws = if scope == "All" {
                ALL_WORKSPACES_ID.to_string()
            } else {
                workspace_id_named(&view, scope, cx)
            };
            view.update(cx, |v, cx| {
                v.sidebar_state.active_workspace_id = ws;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.try_find(ROOM_ROW).is_some(), shown, "{scope}");
            let layout = view.read(cx).sidebar_layout(now_unix_ms());
            assert_eq!(layout.ctrl_digit_order.contains(&key), shown, "{scope}");
        })
        .unwrap();
    }
    let shared = cx.update(|cx| cx.global::<SharedAppStore>().workspace_store.clone());
    let hypertask = cx.update(|cx| workspace_id_named(&view, "Hypertask", cx));
    assert_eq!(shared.effective_workspace_id(&key), hypertask);
}

#[gpui_kit::test]
fn ctrl_tab_and_ctrl_digits_step_onto_and_off_a_room(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    seed_workspaces(&view, &["Hypertask"], cx);
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: hypertask_sessions(),
        },
    );
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    drain(&mut rx);
    let key = room_session_key(HOST, ROOM);
    cx.update_window(handle, |_, window, cx| {
        let hypertask = workspace_id_named(&view, "Hypertask", cx);
        view.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = hypertask;
            let order = v.active_ctrl_digit_order();
            assert_eq!(order.len(), 3, "two bots and the room: {order:?}");
            let room_at = order.iter().position(|k| *k == key).unwrap();

            // Ctrl+<digit> opens the room.
            v.jump_session_index(room_at, cx);
            assert_eq!(v.active_sidebar_item_key().as_deref(), Some(key.as_str()));
            assert!(v.rooms.open.is_some());
            assert!(v.selection.selected_session.is_none());

            // Ctrl+Tab leaves the room for the next chat in sidebar order.
            v.cycle_session(1, cx);
            let next = &order[(room_at + 1) % order.len()];
            assert!(v.rooms.open.is_none());
            assert_eq!(v.active_sidebar_item_key().as_ref(), Some(next));

            // Ctrl+Shift+Tab steps back onto the room.
            v.cycle_session(-1, cx);
            assert_eq!(v.active_sidebar_item_key().as_deref(), Some(key.as_str()));
            assert!(v.selection.selected_session.is_none());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("room-panel").visible());
    })
    .unwrap();
    assert!(drain(&mut rx).iter().any(|r| matches!(
        r,
        ClientRequest::GetRoomHistory { room_id, .. } if room_id == ROOM
    )));
}

#[gpui_kit::test]
fn rooms_drag_into_sections_pin_star_and_move_like_chats(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    // One bot keeps the Advisor section on screen (empty sections are not drawn).
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![make_session("advisor-bot", AgentKind::Claude, "Advisor bot", false)],
        },
    );
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    let key = room_session_key(HOST, ROOM);
    let bot = canonical_session_key(HOST, AgentKind::Claude, "advisor-bot");
    cx.update_window(handle, |_, window, cx| {
        let advisor = view.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.into();
            let store = &mut v.sidebar_state.workspace_store;
            let id = store.create_group(DEFAULT_WORKSPACE_ID, "Advisor", None).id;
            store.toggle_group_for_session(&bot, DEFAULT_WORKSPACE_ID, Some(&id), "");
            cx.notify();
            id
        });
        window.render_frame(cx);
        assert!(text_inside(window, "session-0", "Launch crew"));

        // Drag the room into the Advisor section.
        window.drag_to("session-0", "sidebar-group-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("session-0").is_none());
        assert!(window.find(ROOM_ROW).visible());
        assert_eq!(
            view.read(cx).sidebar_state.workspace_store.session_meta[&key].group_id,
            Some(advisor.clone())
        );

        // Open it from its row, then star it with Alt+S.
        window.click(ROOM_ROW, cx);
        window.render_frame(cx);
        assert!(view.read(cx).rooms.open.is_some());
        window.press("alt-s", cx);
        assert!(view.read(cx).sidebar_state.workspace_store.is_favorite(&key));
    })
    .unwrap();

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state
                .workspace_store
                .toggle_pin(&key, PinScope::Workspace);
            cx.notify();
        });
        window.render_frame(cx);
        let layout = view.read(cx).sidebar_layout(now_unix_ms());
        assert!(layout.pinned_tiles.iter().any(|r| r.session_key == key));
        assert!(text_inside(window, "sidebar-pinned-grid", "Launch crew"));

        // A room is never offered as a member of another room.
        view.update(cx, |v, cx| {
            v.open_room_editor(None, window, cx);
            let candidates = v.room_editor_candidates();
            assert!(candidates.iter().all(|c| c.session_id != ROOM));
            assert!(candidates.iter().all(|c| c.session_key != key));
        });
    })
    .unwrap();

    // A manual move to another workspace sticks across later room updates.
    let multibot = cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let ws = v
                .sidebar_state
                .workspace_store
                .create_workspace("Multi Bot", None)
                .unwrap()
                .id;
            v.sidebar_state
                .workspace_store
                .assign_session_workspace(&key, &ws);
            v.sync_workspace_to_shared(cx);
            ws
        })
    })
    .unwrap();
    push(
        cx,
        &rt,
        ServerEvent::RoomUpdated {
            room: sample_room(),
        },
    );
    cx.update(|cx| {
        let store = &view.read(cx).sidebar_state.workspace_store;
        assert_eq!(store.effective_workspace_id(&key), multibot);
    });
    assert!(
        !drain(&mut rx)
            .iter()
            .any(|r| matches!(r, ClientRequest::SendPrompt { .. })),
        "sidebar actions on a room never prompt a bot"
    );
}

#[gpui_kit::test]
fn section_header_clicks_hide_rows_persist_and_sync_across_windows(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspaces.json");
    let (handle1, view1, rt, _rx, _shutdown) = setup(cx);
    let (handle2, view2) = open_test_view_with_entity(cx);
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![
                make_session("pinned", AgentKind::Claude, "Pinned", false),
                make_session("grouped", AgentKind::Codex, "Grouped", false),
                make_session("recent", AgentKind::Claude, "Recent", false),
            ],
        },
    );
    cx.update_window(handle1, |_, _, cx| {
        view1.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.into();
            let pin = v.session_key_for(&v.connection.sessions[0]);
            let grouped = v.session_key_for(&v.connection.sessions[1]);
            v.sidebar_state
                .workspace_store
                .toggle_pin(&pin, PinScope::Workspace);
            v.sidebar_state.workspace_store.toggle_group_for_session(
                &grouped,
                DEFAULT_WORKSPACE_ID,
                None,
                "Backend",
            );
            v.sidebar_state.persist_to_disk = true;
            v.sidebar_state.workspace_path_override = Some(path.clone());
            v.sync_workspace_to_shared(cx);
            cx.notify();
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle2, |_, _, cx| {
        view2.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = DEFAULT_WORKSPACE_ID.into();
            v.sidebar_state.persist_to_disk = true;
            v.sidebar_state.workspace_path_override = Some(path.clone());
            cx.notify();
        });
    })
    .unwrap();
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );

    let sections = [
        ("sidebar-pinned-header", "sidebar-pinned-grid"),
        ("sidebar-group-0", "sidebar-group-0-item-0"),
        ("sidebar-recents-header", "session-0"),
    ];
    cx.update_window(handle1, |_, window, cx| {
        window.render_frame(cx);
        for (header, row) in sections {
            assert!(window.find(row).visible());
            window.click(header, cx);
            window.render_frame(cx);
            assert!(window.find(header).visible());
            assert!(window.try_find(row).is_none());
        }
        let saved = WorkspaceStore::load_from(&path).unwrap();
        assert!(saved.pinned_section_collapsed);
        assert!(saved.recents_section_collapsed);
        assert!(saved.groups[0].collapsed);
        assert_eq!(saved, view1.read(cx).sidebar_state.workspace_store);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle2, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            view2.read(cx).sidebar_state.workspace_store,
            WorkspaceStore::load_from(&path).unwrap()
        );
        assert!(view2.read(cx).sidebar_state.recents_collapsed);
        for (header, row) in sections {
            assert!(window.find(header).visible());
            assert!(window.try_find(row).is_none());
            window.click(header, cx);
            window.render_frame(cx);
            assert!(window.find(row).visible());
        }
        let saved = WorkspaceStore::load_from(&path).unwrap();
        assert!(!saved.pinned_section_collapsed);
        assert!(!saved.recents_section_collapsed);
        assert!(!saved.groups[0].collapsed);
        assert_eq!(saved, view2.read(cx).sidebar_state.workspace_store);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle1, |_, window, cx| {
        window.render_frame(cx);
        for (header, row) in sections {
            assert!(window.find(header).visible());
            assert!(window.find(row).visible());
        }
        assert!(!view1.read(cx).sidebar_state.recents_collapsed);
        assert_eq!(
            view1.read(cx).sidebar_state.workspace_store,
            WorkspaceStore::load_from(&path).unwrap()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn opening_a_room_loads_history_with_a_badge_per_bot(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_sample_room(cx, handle, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(text_inside(window, "room-header-title", "Launch crew"));
        assert!(window.find("room-member-bot-a").visible());
        assert!(window.find("room-member-bot-b").visible());
        // The human message is a plain right-aligned bubble with no sender badge.
        assert!(text_inside(window, "room-msg-m1", "Plan the launch"));
        assert!(window.try_find("room-sender-m1").is_none());
        // Each bot reply names its sender, so it is clear who answered.
        assert!(text_inside(window, "room-sender-m2", "Planner"));
        assert!(text_inside(window, "room-sender-m3", "Coder"));
        assert!(!text_inside(window, "room-sender-m2", "Coder"));
        let v = view.read(cx);
        assert_eq!(v.rooms.messages.len(), 3);
        assert!(v.selection.selected_session.is_none());
        assert_eq!(v.main_surface, MainSurface::Chat);
    })
    .unwrap();
}

#[gpui_kit::test]
fn alt_c_in_a_room_starts_no_invisible_terminal(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_sample_room(cx, handle, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, _| {
            v.terminal.command_override = Some(stub_terminal_command());
        });
        window.press("alt-c", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).terminal.live_process_count(), 0);
        assert!(view.read(cx).terminal.wake_task.is_none());
        assert_eq!(
            view.read(cx).notice.as_deref(),
            Some("Open a chat to use its terminal.")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn clicking_room_sender_badge_opens_that_session(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![
                make_session("bot-a", AgentKind::Claude, "Planner", false),
                make_session("bot-b", AgentKind::Codex, "Coder", false),
            ],
        },
    );
    open_sample_room(cx, handle, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).rooms.open.is_some());
        assert!(window.find("room-sender-m2").visible());
        assert!(window.find("room-sender-m3").visible());
        // A live sender badge jumps to its bot's chat and leaves the room.
        window.click("room-sender-m2", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
            Some("bot-a")
        );
        assert!(v.rooms.open.is_none());
    })
    .unwrap();

    // A harness switch makes the reply's agent stale, so the session id still resolves it.
    reopen_sample_room(cx, handle);
    push(
        cx,
        &rt,
        ServerEvent::RoomMessageAppend {
            room_id: ROOM.into(),
            message: room_message(
                "m4",
                4,
                Some(("bot-b", "Coder", AgentKind::Claude)),
                "Switched to Codex.",
            ),
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(text_inside(window, "room-sender-m4", "Coder"));
        window.click("room-sender-m4", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(
            v.selection.selected_session.as_ref().map(|s| s.id.as_str()),
            Some("bot-b")
        );
        assert!(v.rooms.open.is_none());
    })
    .unwrap();

    // A sender with no live session stays a plain badge: clicking it changes nothing.
    reopen_sample_room(cx, handle);
    push(
        cx,
        &rt,
        ServerEvent::RoomMessageAppend {
            room_id: ROOM.into(),
            message: room_message(
                "m5",
                5,
                Some(("bot-ghost", "Ghost", AgentKind::Claude)),
                "Still here?",
            ),
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(text_inside(window, "room-sender-m5", "Ghost"));
        window.click("room-sender-m5", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert!(v.rooms.open.is_some());
        assert!(v.selection.selected_session.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_room_appends_add_bot_replies_once(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_sample_room(cx, handle, &rt, &mut rx);
    let reply = room_message(
        "m4",
        4,
        Some(("bot-b", "Coder", AgentKind::Codex)),
        "Shipped.",
    );
    for _ in 0..2 {
        push(
            cx,
            &rt,
            ServerEvent::RoomMessageAppend {
                room_id: ROOM.into(),
                message: reply.clone(),
            },
        );
    }
    let mut elsewhere = room_message(
        "x1",
        1,
        Some(("bot-a", "Planner", AgentKind::Claude)),
        "Other",
    );
    elsewhere.room_id = "room-2".into();
    push(
        cx,
        &rt,
        ServerEvent::RoomMessageAppend {
            room_id: "room-2".into(),
            message: elsewhere,
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(text_inside(window, "room-msg-m4", "Shipped."));
        assert!(text_inside(window, "room-sender-m4", "Coder"));
        assert!(window.try_find("room-msg-x1").is_none());
        let ids: Vec<_> = view
            .read(cx)
            .rooms
            .messages
            .iter()
            .map(|m| m.id.clone())
            .collect();
        assert_eq!(ids, ["m1", "m2", "m3", "m4"]);
        let rooms = &cx.global::<SharedAppStore>().host_rooms[HOST];
        assert_eq!(rooms[0].last_preview.as_deref(), Some("Shipped."));
    })
    .unwrap();
}

#[gpui_kit::test]
fn bot_room_replies_render_through_the_chat_markdown_renderer(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_sample_room(cx, handle, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    let counts = |cx: &mut TestAppContext| {
        view.read_with(cx, |v, _| {
            (
                v.chat_state.markdown_parse_count.load(Ordering::SeqCst),
                v.chat_state.markdown_cache.borrow().misses,
            )
        })
    };
    let (parses, misses) = counts(cx);
    let text = "**Bold headline**\n\n- [Example](https://example.com)\n\nRun `cargo fmt` first.\n\n\
                ┌───┬───┐\n│ K │ V │\n├───┼───┤\n│ a │ 1 │\n└───┴───┘";
    push(
        cx,
        &rt,
        ServerEvent::RoomMessageAppend {
            room_id: ROOM.into(),
            message: room_message(
                "m5",
                5,
                Some(("bot-a", "Planner", AgentKind::Claude)),
                text,
            ),
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(text_inside(window, "room-msg-m5", text));
        // The box table card only exists when the reply went through the chat Markdown path.
        assert!(window.try_find("expand-table-box-room-md-m5-0").is_some());
    })
    .unwrap();
    cx.run_until_parked();
    let (new_parses, new_misses) = counts(cx);
    assert!(new_parses > parses, "{new_parses} <= {parses}");
    assert!(new_misses > misses, "{new_misses} <= {misses}");
}

#[gpui_kit::test]
fn new_room_from_palette_sends_create_and_opens_the_created_room(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    let mut shell = make_session("shell-1", AgentKind::Shell, "Shell", false);
    shell.cwd = None;
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![
                make_session("bot-a", AgentKind::Claude, "Planner", false),
                make_session("bot-b", AgentKind::Codex, "Coder", false),
                shell,
            ],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("New Room", cx);
        window.render_frame(cx);
        assert!(window.find("pal-cmd-new-room").visible());
        window.click("pal-cmd-new-room", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::RoomEditor);
        assert!(window.find("room-editor-panel").visible());
        let input = view.read(cx).rooms.name_input.clone().unwrap();
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
        assert!(window.find("room-editor-member-bot-a").visible());
        assert!(window.find("room-editor-member-bot-b").visible());
        assert!(window.try_find("room-editor-member-shell-1").is_none());
        input.update(cx, |input, cx| input.set_value("Launch crew", window, cx));
        window.click("room-editor-member-bot-a", cx);
        window.click("room-editor-member-bot-b", cx);
        window.render_frame(cx);
        window.click("room-editor-submit", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
    let requests = drain(&mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::CreateRoom { name, member_session_ids }
                if name == "Launch crew" && member_session_ids == &["bot-a", "bot-b"]
        )),
        "submit sends CreateRoom: {requests:?}"
    );

    push(
        cx,
        &rt,
        ServerEvent::RoomCreated {
            room: sample_room(),
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(
            v.rooms
                .open
                .as_ref()
                .map(|o| (o.host.as_str(), o.room_id.as_str())),
            Some((HOST, ROOM))
        );
        assert!(v.selection.selected_session.is_none());
        assert!(window.find("room-panel").visible());
        assert!(window.find(ROOM_ROW).visible());
    })
    .unwrap();
    assert!(drain(&mut rx).iter().any(|r| matches!(
        r,
        ClientRequest::GetRoomHistory { room_id, .. } if room_id == ROOM
    )));
}

fn session_at(id: &str, updated_at_ms: i64) -> SessionSummary {
    SessionSummary {
        updated_at_ms,
        ..make_session(id, AgentKind::Claude, id, false)
    }
}

fn editor_ids(view: &Entity<MultibotView>, cx: &gpui_kit::App) -> Vec<String> {
    view.read(cx)
        .room_editor_candidates()
        .iter()
        .map(|c| c.session_id.clone())
        .collect()
}

#[gpui_kit::test]
fn room_editor_rows_stay_put_while_open_and_refresh_on_reopen(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![
                session_at("bot-a", 3_000),
                session_at("bot-b", 2_000),
                session_at("bot-c", 1_000),
            ],
        },
    );
    let row_tops = |window: &gpui_kit::Window| {
        ["bot-a", "bot-b", "bot-c"].map(|id| {
            window
                .find(format!("room-editor-member-{id}"))
                .bounds()
                .top()
        })
    };
    let opened_tops = cx
        .update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| v.open_room_editor(None, window, cx));
            window.render_frame(cx);
            assert_eq!(editor_ids(&view, cx), ["bot-a", "bot-b", "bot-c"]);
            let tops = row_tops(window);
            assert!(tops[0] < tops[1] && tops[1] < tops[2], "{tops:?}");
            tops
        })
        .unwrap();

    // bot-c gets busy and a new bot appears while the user is ticking rows.
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![
                session_at("bot-c", 9_000),
                session_at("bot-d", 8_000),
                session_at("bot-a", 3_000),
                session_at("bot-b", 2_000),
            ],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::RoomEditor);
        assert_eq!(editor_ids(&view, cx), ["bot-a", "bot-b", "bot-c"]);
        assert_eq!(row_tops(window), opened_tops);
        assert!(window.try_find("room-editor-member-bot-d").is_none());

        view.update(cx, |v, cx| {
            v.close_room_editor(window, cx);
            v.open_room_editor(None, window, cx);
        });
        window.render_frame(cx);
        assert_eq!(editor_ids(&view, cx), ["bot-c", "bot-d", "bot-a", "bot-b"]);
        let c = window.find("room-editor-member-bot-c").bounds().top();
        let a = window.find("room-editor-member-bot-a").bounds().top();
        assert!(c < a, "most recent bot is listed first after reopening");
    })
    .unwrap();
}

#[gpui_kit::test]
fn edit_room_lists_current_members_first_then_newest_sessions(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![
                session_at("bot-a", 1_000),
                session_at("bot-c", 9_000),
            ],
        },
    );
    open_sample_room(cx, handle, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_room_editor(Some(ROOM.into()), window, cx));
        window.render_frame(cx);
        assert_eq!(
            editor_ids(&view, cx),
            ["bot-a", "bot-b", "bot-c"],
            "checked members first, offline members next, then newest sessions"
        );
        assert!(window.find("room-editor-member-bot-b").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn room_editor_search_filters_candidates_and_preserves_checked_selection(
    cx: &mut TestAppContext,
) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: vec![
                make_session("alpha", AgentKind::Claude, "Alpha Bot", false),
                make_session("beta", AgentKind::Codex, "Beta Bot", false),
                make_session("gamma", AgentKind::Claude, "Gamma Bot", false),
            ],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| v.open_room_editor(None, window, cx));
        window.render_frame(cx);
        window.click("room-editor-member-alpha", cx);
        window.render_frame(cx);

        // A query with no match keeps the modal usable and says so.
        focus_room_editor_search(&view, window, cx);
        window.input("zzz", cx);
        window.render_frame(cx);
        assert!(window.try_find("room-editor-member-alpha").is_none());
        assert!(view.read(cx).room_editor_candidates().len() == 3, "rows stay snapshotted");
        assert!(text_inside(
            window,
            "room-editor-members",
            "No matching sessions."
        ));

        // Escape clears a typed query without closing the modal.
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::RoomEditor);
        assert_eq!(view.read(cx).room_editor_search_query(cx), "");
        assert!(window.find("room-editor-member-alpha").visible());

        // Filtering hides the checked Alpha row without unchecking it.
        focus_room_editor_search(&view, window, cx);
        window.input("gam", cx);
        window.render_frame(cx);
        assert!(window.find("room-editor-member-gamma").visible());
        assert!(window.try_find("room-editor-member-alpha").is_none());
        assert!(window.try_find("room-editor-member-beta").is_none());
        window.click("room-editor-member-gamma", cx);
        window.render_frame(cx);

        focus_room_editor_search(&view, window, cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::RoomEditor);
        assert!(window.find("room-editor-member-alpha").visible());
        assert_eq!(
            view.read(cx).rooms.editor.as_ref().unwrap().selected,
            ["alpha", "gamma"],
            "a hidden checked row stays selected"
        );

        let name = view.read(cx).rooms.name_input.clone().unwrap();
        name.update(cx, |input, cx| input.set_value("Search crew", window, cx));
        window.render_frame(cx);
        window.click("room-editor-submit", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();
    let requests = drain(&mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::CreateRoom { name, member_session_ids }
                if name == "Search crew" && member_session_ids == &["alpha", "gamma"]
        )),
        "both checked bots survive the filter: {requests:?}"
    );
}

fn focus_room_editor_search(
    view: &Entity<MultibotView>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    let search = view.read(cx).rooms.search_input.clone().unwrap();
    search.update(cx, |input, cx| input.focus(window, cx));
}

#[test]
fn filter_room_candidates_matches_every_token_case_insensitively() {
    let rows = [
        room_candidate("bot-alpha", "Alpha Bot", AgentKind::Claude),
        room_candidate("bot-beta", "Beta Bot", AgentKind::Codex),
        room_candidate("bot-gamma", "Gamma Runner", AgentKind::Claude),
    ];
    let ids = |query: &str| -> Vec<String> {
        MultibotView::filter_room_candidates(&rows, query)
            .into_iter()
            .map(|row| row.session_id.clone())
            .collect()
    };

    assert_eq!(ids(""), ["bot-alpha", "bot-beta", "bot-gamma"]);
    assert_eq!(ids("   "), ["bot-alpha", "bot-beta", "bot-gamma"]);
    assert_eq!(ids("GAM"), ["bot-gamma"]);
    assert_eq!(ids("beta bot"), ["bot-beta"]);
    assert_eq!(ids("bot-gamma"), ["bot-gamma"]);
    assert_eq!(ids(&AgentKind::Codex.label().to_lowercase()), ["bot-beta"]);
    assert!(ids("alpha codex").is_empty(), "every token must match");
    assert!(ids("nothing here").is_empty());
}

fn room_candidate(session_id: &str, title: &str, agent: AgentKind) -> crate::rooms::RoomCandidate {
    crate::rooms::RoomCandidate {
        session_id: session_id.into(),
        session_key: format!("{HOST}:{session_id}"),
        title: title.into(),
        agent,
        host: HOST.into(),
    }
}

#[test]
fn filter_room_candidates_matches_the_server_name_too() {
    let rows = [
        crate::rooms::RoomCandidate {
            session_id: "VPS Hetzner:endless-id".into(),
            session_key: "vps hetzner:claude:endless-id".into(),
            title: "endless-testing".into(),
            agent: AgentKind::Codex,
            host: "VPS Hetzner".into(),
        },
        crate::rooms::RoomCandidate {
            session_id: "valentinyeo-id".into(),
            session_key: format!("{HOST}:valentinyeo-id"),
            title: "valentinyeo.com".into(),
            agent: AgentKind::Claude,
            host: "VPS Contabo".into(),
        },
    ];
    let ids = |query: &str| -> Vec<String> {
        MultibotView::filter_room_candidates(&rows, query)
            .into_iter()
            .map(|row| row.session_id.clone())
            .collect()
    };
    assert_eq!(ids("hetzner"), ["VPS Hetzner:endless-id"]);
    assert_eq!(ids("contabo"), ["valentinyeo-id"]);
    assert_eq!(ids("contabo hetzner"), Vec::<String>::new());
}

#[test]
fn room_member_host_and_id_parses_local_and_cross_host_members() {
    let room_host = "VPS Contabo";
    assert_eq!(
        crate::rooms::room_member_host_and_id(room_host, "d72676d5-71b7"),
        ("VPS Contabo", "d72676d5-71b7")
    );
    assert_eq!(
        crate::rooms::room_member_host_and_id(room_host, "VPS Hetzner:d72676d5-71b7"),
        ("VPS Hetzner", "d72676d5-71b7")
    );
    // A member of the room's own host that happens to contain a colon keeps its id whole.
    assert_eq!(
        crate::rooms::room_member_host_and_id(room_host, "VPS Hetzner:"),
        ("VPS Contabo", "VPS Hetzner:")
    );
    assert_eq!(
        crate::rooms::room_member_host_and_id(room_host, ":abc"),
        ("VPS Contabo", ":abc")
    );
}

const ROOM_HOST: &str = "VPS Contabo";
const PEER_HOST: &str = "VPS Hetzner";

/// Feeds an event for a named host through the production App-scope path.
fn push_host(
    cx: &mut TestAppContext,
    rt: &Arc<tokio::runtime::Runtime>,
    host: &str,
    event: ServerEvent,
) {
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(
            host,
            1,
            UiBridgeEvent::Server(event),
            rt,
            cx,
        );
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn room_editor_lists_sessions_across_all_connected_hosts_and_submits_peer_member_ids(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (mut rx_room_host, _shutdown) = cx.update(|cx| install_test_host(cx, ROOM_HOST));
    cx.update(|cx| install_test_host(cx, PEER_HOST));
    cx.run_until_parked();
    push_host(
        cx,
        &rt,
        ROOM_HOST,
        ServerEvent::Sessions {
            sessions: vec![session_at("valentinyeo-id", 2_000)],
        },
    );
    push_host(
        cx,
        &rt,
        PEER_HOST,
        ServerEvent::Sessions {
            sessions: vec![session_at("endless-id", 3_000)],
        },
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // The room host is this window's active server, exactly as when a chat is open.
        view.update(cx, |v, _| {
            v.selection.selected_session_host = Some(ROOM_HOST.to_string());
        });
        view.update(cx, |v, cx| v.open_room_editor(None, window, cx));
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).rooms.editor.as_ref().map(|e| e.host.clone()),
            Some(ROOM_HOST.to_string())
        );
        // Both servers appear, the peer under its `<host>:<session id>` member id.
        assert_eq!(
            editor_ids(&view, cx),
            ["VPS Hetzner:endless-id", "valentinyeo-id"]
        );
        assert!(window.find("room-editor-member-valentinyeo-id").visible());
        assert!(
            window
                .find("room-editor-member-VPS Hetzner:endless-id")
                .visible()
        );
        // The existing agent pill names the server a remote bot runs on.
        assert!(text_inside(
            window,
            "room-editor-panel",
            "VPS Hetzner · Claude"
        ));

        // Searching by server narrows the checklist to that server.
        let rows: Vec<String> = MultibotView::filter_room_candidates(
            view.read(cx).room_editor_candidates(),
            "hetzner",
        )
        .into_iter()
        .map(|candidate| candidate.session_id.clone())
        .collect();
        assert_eq!(rows, ["VPS Hetzner:endless-id"]);

        view.update(cx, |v, cx| {
            v.toggle_room_member("valentinyeo-id", cx);
            v.toggle_room_member("VPS Hetzner:endless-id", cx);
            cx.notify();
        });
        let input = view.read(cx).rooms.name_input.clone().unwrap();
        input.update(cx, |input, cx| input.set_value("Personal Brand", window, cx));
        view.update(cx, |v, cx| v.submit_room_editor(window, cx));
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
    })
    .unwrap();

    let requests = drain(&mut rx_room_host);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::CreateRoom { name, member_session_ids }
                if name == "Personal Brand"
                    && member_session_ids == &["valentinyeo-id", "VPS Hetzner:endless-id"]
        )),
        "submit sends the room host both local and peer member ids: {requests:?}"
    );
}

#[gpui_kit::test]
fn room_editor_scroll_wheel_does_not_scroll_background_chat(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, point};
    let (handle, view) = open_test_view_with_entity(cx);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.main_surface = MainSurface::Chat;
            v.selection.selected_session =
                Some(make_session("chat-1", AgentKind::Claude, "Chat", false));
            v.history.messages = (0..40)
                .map(|index| ChatMessage {
                    id: format!("wheel-{index}"),
                    role: MessageRole::User,
                    text: format!("Message {index}\nSecond line\nThird line"),
                    ..Default::default()
                })
                .collect();
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        let chat = view.read(cx).chat_state.scroll_handle.clone();
        assert!(
            chat.max_offset().y > px(0.0),
            "the chat behind the modal must scroll for this test to prove anything"
        );

        // Control: the same wheel over the chat does move it.
        window.scroll(
            "chat-scroll",
            ScrollDelta::Pixels(point(px(0.0), px(400.0))),
            cx,
        );
        assert_ne!(
            chat.offset().y,
            -chat.max_offset().y,
            "a wheel over the chat scrolls it"
        );

        view.update(cx, |v, cx| v.open_room_editor(None, window, cx));
        window.render_frame(cx);
        let before = chat.offset();
        window.scroll(
            "room-editor-scroll",
            ScrollDelta::Pixels(point(px(0.0), px(400.0))),
            cx,
        );
        assert_eq!(
            chat.offset().y,
            before.y,
            "a wheel over the room editor must not scroll the chat behind it"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn room_composer_sends_room_message_with_mention_text(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_sample_room(cx, handle, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            let targets = v.room_mention_targets(cx).unwrap();
            let names: Vec<_> = targets.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, ["Planner", "Coder"]);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("@coder ship it", window, cx)
            });
            v.send_current_prompt(window, cx);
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
    })
    .unwrap();
    let requests = drain(&mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::SendRoomMessage { room_id, text }
                if room_id == ROOM && text == "@coder ship it"
        )),
        "room composer sends SendRoomMessage: {requests:?}"
    );
    assert!(
        !requests
            .iter()
            .any(|r| matches!(r, ClientRequest::SendPrompt { .. })),
        "a room message never goes to a single session"
    );
}

#[gpui_kit::test]
fn the_secret_command_in_a_room_never_becomes_a_room_message(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_sample_room(cx, handle, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("/secret op://prod/stripe/key", window, cx)
            });
            v.send_current_prompt(window, cx);
        });
    })
    .unwrap();
    let requests = drain(&mut rx);
    assert!(
        requests
            .iter()
            .any(|r| matches!(r, ClientRequest::StageSecrets { .. }))
    );
    assert!(
        !requests
            .iter()
            .any(|r| matches!(r, ClientRequest::SendRoomMessage { .. }))
    );
}

/// Opens the sample room with `bot-a` live under the `F2` title "HT Product Lead".
fn open_renamed_room(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
    rt: &Arc<tokio::runtime::Runtime>,
    rx: &mut mpsc::UnboundedReceiver<ClientRequest>,
) -> (String, String) {
    use multibot_core::workspaces::canonical_session_key;
    let planner = canonical_session_key(HOST, AgentKind::Claude, "bot-a");
    let coder = canonical_session_key(HOST, AgentKind::Codex, "bot-b");
    push(
        cx,
        rt,
        ServerEvent::Sessions {
            sessions: vec![make_session("bot-a", AgentKind::Claude, "Planner", false)],
        },
    );
    view.update(cx, |v, cx| {
        v.sidebar_state
            .workspace_store
            .apply_session_rename(&planner, "HT Product Lead")
            .unwrap();
        v.sync_workspace_to_shared(cx);
    });
    open_sample_room(cx, handle, rt, rx);
    drain(rx);
    (planner, coder)
}

#[gpui_kit::test]
fn room_mentions_use_session_titles_send_ids_and_render_chips(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    let (planner, coder) = open_renamed_room(cx, handle, &view, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            let targets = v.room_mention_targets(cx).unwrap();
            let rows: Vec<_> = targets
                .iter()
                .map(|t| (t.name.as_str(), t.detail.as_str(), t.session_key.as_str()))
                .collect();
            assert_eq!(
                rows,
                [
                    ("HT Product Lead", "Claude · /srv/app · vps", planner.as_str()),
                    ("Coder", "Codex ·  · vps", coder.as_str()),
                ]
            );
            assert_eq!(targets[0].aliases, ["planner", "Planner"]);
            assert_eq!(targets[1].aliases, ["coder"]);
            v.inputs.prompt_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
        });
        window.render_frame(cx);
        for key in ["@", "h", "t"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert!(window.find("mention-picker").visible());
        let picked: Vec<_> = view
            .read(cx)
            .mention_picker_state
            .filtered
            .iter()
            .map(|t| t.name.clone())
            .collect();
        assert_eq!(picked.first().map(String::as_str), Some("HT Product Lead"));
        assert!(!picked.iter().any(|n| n == "planner"), "{picked:?}");
        window.press("enter", cx);
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.replace("plan it", window, cx));
            v.send_current_prompt(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let requests = drain(&mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::SendRoomMessage { room_id, text }
                if room_id == ROOM && text == "@HT Product Lead{bot-a} plan it"
        )),
        "a picked room mention is sent bound to its session: {requests:?}"
    );
    // A fresh send and a legacy `@alias` both render as titled chips that jump to the session.
    push(
        cx,
        &rt,
        ServerEvent::RoomMessageAppend {
            room_id: ROOM.into(),
            message: room_message(
                "m4",
                4,
                None,
                "@HT Product Lead{bot-a} plan it, @coder ship",
            ),
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(text_inside(window, "room-msg-m4", "@HT Product Lead"));
        assert!(text_inside(window, "room-msg-m4", "@Coder"));
        for key in [&planner, &coder] {
            let url = crate::mention_picker::mention_url(key);
            assert!(window.try_find(gpui_kit::SharedString::from(url)).is_some(), "{key}");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn room_member_pill_inserts_an_atomic_titled_mention(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_renamed_room(cx, handle, &view, &rt, &mut rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(text_inside(window, "room-member-bot-a", "HT Product Lead"));
        window.click("room-member-bot-a", cx);
        window.render_frame(cx);
        window.click("room-member-bot-b", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        let input = v.inputs.prompt_input.read(cx);
        assert_eq!(input.value().as_ref(), "@HT Product Lead @Coder ");
        assert_eq!(input.tokens().len(), 2);
        assert_eq!(
            v.bound_mention_prompt(cx).trim(),
            "@HT Product Lead{bot-a} @Coder{bot-b}"
        );
    })
    .unwrap();
}

fn skill(name: &str) -> SlashCommandItem {
    SlashCommandItem {
        name: name.into(),
        description: format!("{name} skill"),
        trigger: "/".into(),
        source: "user_skill".into(),
        opens_in_terminal: false,
    }
}

/// Opens a room whose first member runs Antigravity and returns what opening it sent.
fn open_antigravity_room(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
    rt: &Arc<tokio::runtime::Runtime>,
    rx: &mut mpsc::UnboundedReceiver<ClientRequest>,
) -> Vec<ClientRequest> {
    push(
        cx,
        rt,
        ServerEvent::Sessions {
            sessions: vec![
                make_session("bot-a", AgentKind::Antigravity, "Planner", false),
                make_session("bot-b", AgentKind::Codex, "Coder", false),
            ],
        },
    );
    let mut room = sample_room();
    room.members[0].agent = AgentKind::Antigravity;
    push(cx, rt, ServerEvent::Rooms { rooms: vec![room] });
    drain(rx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(ROOM_ROW, cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.inputs
                .prompt_input
                .update(cx, |input, cx| input.focus(window, cx));
        });
        window.render_frame(cx);
    })
    .unwrap();
    drain(rx)
}

fn picker_names(view: &Entity<MultibotView>, cx: &App) -> Vec<String> {
    view.read(cx)
        .slash_picker_state
        .filtered
        .iter()
        .map(|item| item.name.clone())
        .collect()
}

#[gpui_kit::test]
fn room_pickers_overlay_the_thread_without_moving_it(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_antigravity_room(cx, handle, &view, &rt, &mut rx);
    push(
        cx,
        &rt,
        ServerEvent::Commands {
            agent: AgentKind::Antigravity,
            cwd: Some("/srv/app".into()),
            items: vec![skill("poteto-mode"), skill("valentin-mode")],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        for (keys, picker, item, expected) in [
            (&["/", "v", "a", "l"][..], "slash-picker", "slash-item-0", "/valentin-mode "),
            (&["@", "p", "l", "a"][..], "mention-picker", "mention-item-0", "@Planner "),
        ] {
            view.update(cx, |v, cx| {
                v.inputs.prompt_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            window.render_frame(cx);
            let thread = window.find("room-thread").bounds();
            let pill = window.find("room-composer-pill").bounds();
            for key in keys {
                window.press(key, cx);
            }
            window.render_frame(cx);
            let popup = window.find(picker);
            assert!(popup.visible(), "{picker}");
            let popup = popup.bounds();
            assert!(popup.bottom() <= pill.top(), "{picker} floats above the composer");
            assert_eq!((popup.left(), popup.right()), (pill.left(), pill.right()), "{picker}");
            assert_eq!(
                window.find("room-thread").bounds(),
                thread,
                "{picker} must not shrink the room thread and push it up"
            );
            assert_eq!(window.find("room-composer-pill").bounds(), pill, "{picker}");
            window.click(item, cx);
            window.render_frame(cx);
            let v = view.read(cx);
            assert!(!v.slash_picker_state.is_open() && !v.mention_picker_state.is_open());
            assert_eq!(v.inputs.prompt_input.read(cx).value().as_ref(), expected);
        }
    })
    .unwrap();
    assert!(
        !drain(&mut rx)
            .iter()
            .any(|r| matches!(r, ClientRequest::SendRoomMessage { .. })),
        "clicking a picker row never sends"
    );
}

#[gpui_kit::test]
fn opening_a_room_loads_its_member_harness_slash_commands(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    let requests = open_antigravity_room(cx, handle, &view, &rt, &mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::ListCommands { agent: AgentKind::Antigravity, cwd: Some(cwd) }
                if cwd == "/srv/app"
        )),
        "opening a room asks its host for the member harness's skills: {requests:?}"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.active_composer_agent()),
        AgentKind::Antigravity
    );
    // A single `@mention` switches the slash commands to that member's harness.
    cx.update_window(handle, |_, window, cx| {
        for key in ["@", "c", "o", "d"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert!(view.read(cx).mention_picker_state.is_open());
        window.press("tab", cx);
        window.press("/", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "@Coder /"
        );
        let v = view.read(cx);
        assert!(v.slash_picker_state.is_open());
        assert_eq!(v.slash_picker_state.agent, AgentKind::Codex);
    })
    .unwrap();
    assert!(drain(&mut rx).iter().any(|r| matches!(
        r,
        ClientRequest::ListCommands {
            agent: AgentKind::Codex,
            ..
        }
    )));
}

#[gpui_kit::test]
fn room_composer_autocompletes_skills_alongside_mentions(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_antigravity_room(cx, handle, &view, &rt, &mut rx);
    push(
        cx,
        &rt,
        ServerEvent::Commands {
            agent: AgentKind::Antigravity,
            cwd: Some("/srv/app".into()),
            items: vec![skill("poteto-mode"), skill("valentin-mode")],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        for key in ["/", "v", "a", "l"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert!(window.find("slash-picker").visible());
        assert_eq!(
            view.read(cx).slash_picker_state.agent,
            AgentKind::Antigravity
        );
        assert_eq!(
            picker_names(&view, cx).first().map(String::as_str),
            Some("valentin-mode")
        );
        window.press("tab", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).slash_picker_state.is_open());
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/valentin-mode "
        );
        // `@mention` autocomplete still works in the same message.
        for key in ["@", "p", "l", "a"] {
            window.press(key, cx);
        }
        window.render_frame(cx);
        assert!(window.find("mention-picker").visible());
        assert!(!view.read(cx).slash_picker_state.is_open());
        window.press("enter", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).mention_picker_state.is_open());
        window.input("ship it", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).inputs.prompt_input.read(cx).value().as_ref(),
            "/valentin-mode @Planner ship it"
        );
    })
    .unwrap();
    assert!(
        !drain(&mut rx)
            .iter()
            .any(|r| matches!(r, ClientRequest::SendRoomMessage { .. })),
        "accepting a skill or mention never sends"
    );
    cx.update_window(handle, |_, window, cx| {
        window.press("enter", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert!(v.inputs.prompt_input.read(cx).value().is_empty());
        assert!(!v.slash_picker_state.is_open());
        // One use for the pick, one for the send.
        assert_eq!(v.settings.slash_command_usage["valentin-mode"].count, 2);
    })
    .unwrap();
    let requests = drain(&mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::SendRoomMessage { room_id, text }
                if room_id == ROOM && text == "/valentin-mode @Planner{bot-a} ship it"
        )),
        "Enter sends the skill and mention to the room: {requests:?}"
    );
}

#[gpui_kit::test]
fn ctrl_slash_in_a_room_browses_the_member_harness_commands(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_antigravity_room(cx, handle, &view, &rt, &mut rx);
    push(
        cx,
        &rt,
        ServerEvent::Commands {
            agent: AgentKind::Antigravity,
            cwd: Some("/srv/app".into()),
            items: vec![skill("poteto-mode"), skill("valentin-mode")],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-/", cx);
        window.render_frame(cx);
        assert!(window.find("slash-picker").visible());
        let state = &view.read(cx).slash_picker_state;
        assert!(state.is_open() && state.browse_mode);
        assert_eq!(state.agent, AgentKind::Antigravity);
        let names = picker_names(&view, cx);
        assert!(names.contains(&"poteto-mode".to_string()));
        assert!(names.contains(&"valentin-mode".to_string()));
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).slash_picker_state.selected, 1);
        window.press("escape", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert!(!v.slash_picker_state.is_open());
        assert!(v.rooms.open.is_some(), "Esc closes only the picker");
    })
    .unwrap();
}

#[gpui_kit::test]
fn rooms_show_the_group_icon_by_default_and_take_a_custom_icon(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let red = dir.path().join("red.png");
    let blue = dir.path().join("blue.png");
    std::fs::write(&red, include_bytes!("../test_fixtures/favicon-red.png")).unwrap();
    std::fs::write(&blue, include_bytes!("../test_fixtures/favicon-blue.png")).unwrap();
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    view.update(cx, |v, _| {
        v.sidebar_state.favicon_dir_override = Some(dir.path().join("cache"));
    });
    seed_workspaces(&view, &["Hypertask"], cx);
    push(
        cx,
        &rt,
        ServerEvent::Sessions {
            sessions: hypertask_sessions(),
        },
    );
    open_sample_room(cx, handle, &rt, &mut rx);
    let key = room_session_key(HOST, ROOM);
    let bot_key = canonical_session_key(HOST, AgentKind::Claude, "bot-a");
    let hypertask = cx.update(|cx| workspace_id_named(&view, "Hypertask", cx));
    view.update(cx, |v, cx| {
        v.sidebar_state.active_workspace_id = hypertask.clone();
        v.apply_workspace_favicon_file(&hypertask, &red, cx).unwrap();
        assert!(v.selection.selected_session.is_none(), "a Room is open");
        let store = &v.sidebar_state.workspace_store;
        assert_eq!(store.effective_workspace_id(&key), hypertask);
        assert!(store.resolve_session_favicon(&bot_key).is_some());
        assert_eq!(store.resolve_session_favicon(&key), None);
    });
    let id = |prefix: &str, part: &str| {
        gpui_kit::ElementId::Name(format!("{prefix}-{part}-{key}").into())
    };
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for prefix in ["sidebar", "room-header"] {
            assert!(window.find(id(prefix, "icon")).visible(), "{prefix} group icon");
            assert!(window.try_find(id(prefix, "favicon")).is_none(), "{prefix} favicon");
        }
    })
    .unwrap();

    let command = |view: &Entity<MultibotView>, cx: &mut TestAppContext, cmd: &str| {
        view.read_with(cx, |v, _| {
            v.build_palette_command_catalog(now_unix_ms())
                .into_iter()
                .find(|c| c.id == cmd)
                .map(|c| c.label)
        })
    };
    assert_eq!(
        command(&view, cx, "pal-cmd-set-session-favicon").as_deref(),
        Some("Set room icon...")
    );
    assert_eq!(command(&view, cx, "pal-cmd-clear-session-favicon"), None);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("ctrl-k", cx);
        window.input("Set room icon", cx);
        window.render_frame(cx);
        window.click(
            gpui_kit::ElementId::Name("pal-cmd-set-session-favicon".into()),
            cx,
        );
    })
    .unwrap();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![blue.clone()]));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let meta = &v.sidebar_state.workspace_store.session_meta[&key];
        assert!(meta.favicon.is_some());
    });
    assert_eq!(
        command(&view, cx, "pal-cmd-clear-session-favicon").as_deref(),
        Some("Clear room icon")
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for prefix in ["sidebar", "room-header"] {
            assert!(window.find(id(prefix, "favicon")).visible(), "{prefix} custom icon");
        }
    })
    .unwrap();

    view.update(cx, |v, cx| v.clear_session_favicon(&key, cx));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for prefix in ["sidebar", "room-header"] {
            assert!(window.try_find(id(prefix, "favicon")).is_none(), "{prefix} cleared");
            assert!(window.find(id(prefix, "icon")).visible(), "{prefix} group icon back");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn f2_room_rename_sends_update_room_members_and_does_not_leave_local_title_override(
    cx: &mut TestAppContext,
) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    open_sample_room(cx, handle, &rt, &mut rx);
    let key = room_session_key(HOST, ROOM);
    let expected_members = vec!["bot-a".to_string(), "bot-b".to_string()];
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            view.update(cx, |v, cx| v.commit_session_rename(&key, "MGMT", cx)),
            "a connected room rename commits"
        );
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).room_sidebar_item(&key).unwrap().summary.title,
            "MGMT",
            "the sidebar row shows the new room name"
        );
    })
    .unwrap();
    let requests = drain(&mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::UpdateRoomMembers { room_id, name, member_session_ids }
                if room_id == ROOM
                    && name.as_deref() == Some("MGMT")
                    && *member_session_ids == expected_members
        )),
        "renaming a room asks the daemon to rename it: {requests:?}"
    );
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_rooms[HOST][0].name, "MGMT");
        assert!(
            !store.workspace_store.session_titles.contains_key(&key),
            "a room rename keeps no local title override"
        );
    });
    view.read_with(cx, |v, _| {
        assert!(!v.sidebar_state.workspace_store.session_titles.contains_key(&key));
    });
}

#[gpui_kit::test]
fn room_rename_when_disconnected_reports_notice_and_does_not_save_local_override(
    cx: &mut TestAppContext,
) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        if let Some(entry) = store.host_connections.get_mut(HOST) {
            entry.daemon_tx = None;
            entry.connected = false;
            entry.status = "Disconnected".into();
        }
        store.bump_revision();
    });
    cx.run_until_parked();
    let key = room_session_key(HOST, ROOM);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).tx_for_host(HOST).is_none(), "host is disconnected");
        assert!(
            !view.update(cx, |v, cx| v.commit_session_rename(&key, "MGMT", cx)),
            "a disconnected room rename does not commit"
        );
        let notice = view.read(cx).notice.clone().unwrap_or_default();
        assert!(notice.contains("Not connected"), "{notice}");
    })
    .unwrap();
    assert!(
        drain(&mut rx)
            .iter()
            .all(|r| !matches!(r, ClientRequest::UpdateRoomMembers { .. }))
    );
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_rooms[HOST][0].name, "Launch crew");
        assert!(!store.workspace_store.session_titles.contains_key(&key));
    });
}

#[gpui_kit::test]
fn rooms_list_reconciles_existing_local_room_title_override_to_daemon_and_clears_override(
    cx: &mut TestAppContext,
) {
    let (_handle, view, rt, mut rx, _shutdown) = setup(cx);
    let key = room_session_key(HOST, ROOM);
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        let _ = store.workspace_store.apply_session_rename(&key, "MGMT");
        store.bump_revision();
    });
    let mut room = sample_room();
    room.name = "error".into();
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![room],
        },
    );
    let expected_members = vec!["bot-a".to_string(), "bot-b".to_string()];
    let requests = drain(&mut rx);
    assert!(
        requests.iter().any(|r| matches!(
            r,
            ClientRequest::UpdateRoomMembers { room_id, name, member_session_ids }
                if room_id == ROOM
                    && name.as_deref() == Some("MGMT")
                    && *member_session_ids == expected_members
        )),
        "a local title override is pushed to the daemon as the room name: {requests:?}"
    );
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_rooms[HOST][0].name, "MGMT");
        assert!(!store.workspace_store.session_titles.contains_key(&key));
    });
    view.read_with(cx, |v, _| {
        assert!(!v.sidebar_state.workspace_store.session_titles.contains_key(&key))
    });
}

#[gpui_kit::test]
fn room_updated_clears_stale_local_title_override(cx: &mut TestAppContext) {
    let (_handle, view, rt, _rx, _shutdown) = setup(cx);
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    let key = room_session_key(HOST, ROOM);
    cx.update(|cx| {
        let store = cx.global_mut::<SharedAppStore>();
        let _ = store.workspace_store.apply_session_rename(&key, "Stale local name");
        store.bump_revision();
    });
    let mut renamed = sample_room();
    renamed.name = "Renamed on Android".into();
    push(cx, &rt, ServerEvent::RoomUpdated { room: renamed });
    cx.update(|cx| {
        let store = cx.global::<SharedAppStore>();
        assert_eq!(store.host_rooms[HOST][0].name, "Renamed on Android");
        assert!(
            !store.workspace_store.session_titles.contains_key(&key),
            "the server name must never be shadowed by a stale local override"
        );
    });
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.room_sidebar_item(&key).unwrap().summary.title,
            "Renamed on Android"
        );
    });
}
