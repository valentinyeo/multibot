use super::*;
use crate::palette::PaletteMode;
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, WorkspaceStore, canonical_session_key,
};
use multibot_proto::{RoomMember, RoomMessage, RoomSenderKind, RoomSummary};

const HOST: &str = "vps";
const ROOM: &str = "room-1";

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
        window.click("sidebar-room-room-1", cx);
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

#[gpui_kit::test]
fn rooms_sidebar_section_stays_hidden_until_rooms_arrive(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    push(cx, &rt, ServerEvent::Rooms { rooms: Vec::new() });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("sidebar-rooms").is_none());
        assert!(window.try_find("sidebar-rooms-header").is_none());
    })
    .unwrap();

    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("sidebar-rooms-header").visible());
        assert!(window.find("sidebar-room-room-1").visible());
        assert!(text_inside(window, "sidebar-room-room-1", "Launch crew"));
        assert!(text_inside(window, "sidebar-room-count-room-1", "2"));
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
        assert!(window.try_find("sidebar-rooms").is_none());
    })
    .unwrap();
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
            v.sidebar_state.workspace_store.toggle_pin(&pin, false);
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
        ("sidebar-rooms-header", "sidebar-room-room-1"),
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
        assert!(saved.rooms_section_collapsed);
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
        assert!(!saved.rooms_section_collapsed);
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
        assert!(window.find("sidebar-room-room-1").visible());
    })
    .unwrap();
    assert!(drain(&mut rx).iter().any(|r| matches!(
        r,
        ClientRequest::GetRoomHistory { room_id, .. } if room_id == ROOM
    )));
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
            assert_eq!(names, ["planner", "coder"]);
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

/// Creates `Hypertask` and `Multi Bot`, puts both `sample_room` bots in `Hypertask`, and
/// returns the two workspace ids.
fn hypertask_room_workspaces(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
) -> (String, String) {
    let mut ids = None;
    cx.update_window(handle, |_, _, cx| {
        view.update(cx, |v, cx| {
            let store = &mut v.sidebar_state.workspace_store;
            let ht = store.create_workspace("Hypertask", None).unwrap().id;
            let mb = store.create_workspace("Multi Bot", None).unwrap().id;
            for member in &sample_room().members {
                store.assign_session_workspace(
                    &canonical_session_key(HOST, member.agent, &member.session_id),
                    &ht,
                );
            }
            v.sync_workspace_to_shared(cx);
            cx.notify();
            ids = Some((ht, mb));
        });
    })
    .unwrap();
    cx.run_until_parked();
    ids.unwrap()
}

fn show_workspace(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
    workspace_id: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.sidebar_state.active_workspace_id = workspace_id.to_string();
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
}

fn sidebar_shows_room(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) -> bool {
    cx.update_window(handle, |_, window, _| {
        let header = window.try_find("sidebar-rooms").is_some();
        let row = window.try_find("sidebar-room-room-1").is_some();
        assert_eq!(
            header, row,
            "the Rooms header shows exactly when a room row does"
        );
        row
    })
    .unwrap()
}

#[gpui_kit::test]
fn rooms_show_only_in_their_members_workspace_and_all(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    let (ht, mb) = hypertask_room_workspaces(cx, handle, &view);
    push(
        cx,
        &rt,
        ServerEvent::Rooms {
            rooms: vec![sample_room()],
        },
    );
    show_workspace(cx, handle, &view, ALL_WORKSPACES_ID);
    assert!(sidebar_shows_room(cx, handle));
    cx.update_window(handle, |_, window, _| {
        assert!(window.find("sidebar-rooms").visible());
        assert!(window.find("sidebar-room-room-1").visible());
    })
    .unwrap();
    show_workspace(cx, handle, &view, &ht);
    assert!(sidebar_shows_room(cx, handle));
    show_workspace(cx, handle, &view, &mb);
    assert!(!sidebar_shows_room(cx, handle));
    show_workspace(cx, handle, &view, DEFAULT_WORKSPACE_ID);
    assert!(!sidebar_shows_room(cx, handle));
}

#[gpui_kit::test]
fn move_room_to_workspace_palette_moves_it_between_sidebars(cx: &mut TestAppContext) {
    let (handle, view, rt, mut rx, _shutdown) = setup(cx);
    let (ht, mb) = hypertask_room_workspaces(cx, handle, &view);
    open_sample_room(cx, handle, &rt, &mut rx);
    show_workspace(cx, handle, &view, &ht);
    assert!(sidebar_shows_room(cx, handle));

    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let command = view
            .read(cx)
            .build_palette_rows("Move Room", now_unix_ms())
            .into_iter()
            .find(|row| {
                matches!(row, PaletteRow::Command { id, .. } if id == "pal-cmd-move-room-workspace")
            })
            .expect("an open room offers Rooms: Move Room to Workspace");
        view.update(cx, |v, cx| {
            v.execute_palette_row(command, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).palette_state.mode,
            PaletteMode::MoveRoomToWorkspace {
                host: HOST.into(),
                room_id: ROOM.into(),
            }
        );
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);

        let target_id = format!("pal-move-room-ws-target:{mb}");
        let target = view
            .read(cx)
            .build_palette_rows("Multi", now_unix_ms())
            .into_iter()
            .find(|row| matches!(row, PaletteRow::Command { id, .. } if id == &target_id))
            .expect("the picker lists Multi Bot");
        view.update(cx, |v, cx| {
            v.execute_palette_row(target, now_unix_ms(), Some(window), cx);
        });
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::None);
        assert_eq!(
            v.sidebar_state
                .workspace_store
                .room_workspaces
                .get(&WorkspaceStore::room_key(HOST, ROOM)),
            Some(&mb)
        );
    })
    .unwrap();
    assert!(!sidebar_shows_room(cx, handle));
    show_workspace(cx, handle, &view, &mb);
    assert!(sidebar_shows_room(cx, handle));
    show_workspace(cx, handle, &view, ALL_WORKSPACES_ID);
    assert!(sidebar_shows_room(cx, handle));
}
