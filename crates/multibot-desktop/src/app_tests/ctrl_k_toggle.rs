//! Ctrl+K opens with the item the user was on before this one focused, so Ctrl+K -> Enter
//! flips between two chats or rooms whichever way the user last switched (MBRU-368).

use super::*;
use multibot_core::workspaces::room_session_key;
use multibot_proto::{RoomMember, RoomSummary};

const HOST: &str = "vps";
const ROOM: &str = "room-1";

type Setup = (
    gpui_kit::AnyWindowHandle,
    Entity<MultibotView>,
    Arc<tokio::runtime::Runtime>,
    mpsc::UnboundedReceiver<ClientRequest>,
    oneshot::Receiver<()>,
);

/// `z` and `a` live in Hypertask, `b` in Multi Bot, all on one connected host.
fn setup(cx: &mut TestAppContext) -> Setup {
    let (handle, view) = open_test_view_with_entity(cx);
    let rt = view.read_with(cx, |v, _| v.runtime.clone());
    let (rx, shutdown) = cx.update(|cx| install_test_host(cx, HOST));
    cx.run_until_parked();
    // A server hint only routes a chat into a workspace the user already has, so seed the
    // workspace splits this suite walks.
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            for name in ["Hypertask", "Multi Bot"] {
                v.sidebar_state
                    .workspace_store
                    .create_workspace(name, None)
                    .unwrap();
            }
            v.sync_workspace_to_shared(cx);
        });
    });
    let sessions = [("z", "Hypertask"), ("a", "Hypertask"), ("b", "Multi Bot")]
        .into_iter()
        .map(|(id, workspace)| SessionSummary {
            workspace: Some(workspace.into()),
            ..make_session(id, AgentKind::Claude, id, false)
        })
        .collect();
    push(cx, &rt, ServerEvent::Sessions { sessions });
    (handle, view, rt, rx, shutdown)
}

fn push(cx: &mut TestAppContext, rt: &Arc<tokio::runtime::Runtime>, event: ServerEvent) {
    cx.update(|cx| {
        MultibotView::apply_host_bridge_event_to_app(HOST, 1, UiBridgeEvent::Server(event), rt, cx);
    });
    cx.run_until_parked();
}

fn room() -> RoomSummary {
    RoomSummary {
        id: ROOM.into(),
        name: "Launch crew".into(),
        members: ["z", "a"]
            .into_iter()
            .map(|id| RoomMember {
                session_id: id.into(),
                alias: id.into(),
                display_name: id.into(),
                agent: AgentKind::Claude,
            })
            .collect(),
        updated_at_ms: 1_700_000_000_000,
        last_preview: None,
        message_count: 0,
    }
}

fn key(id: &str) -> String {
    canonical_session_key(HOST, AgentKind::Claude, id)
}

fn open(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
    key: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.open_session_key_with_tracking(key, false, cx));
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(active(view, cx).as_deref(), Some(key));
}

fn active(view: &Entity<MultibotView>, cx: &mut TestAppContext) -> Option<String> {
    view.read_with(cx, |v, _| v.active_sidebar_item_key())
}

/// Presses Ctrl+K and returns the session row the palette focuses.
fn ctrl_k(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
) -> String {
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-k", cx);
        window.render_frame(cx);
        let v = view.read(cx);
        assert_eq!(v.active_modal, ActiveModal::Palette);
        let query = v.inputs.palette_input.read(cx).value().to_string();
        let focused = v
            .build_palette_rows(&query, now_unix_ms())
            .into_iter()
            .filter(|row| !matches!(row, PaletteRow::Header(_)))
            .nth(v.palette_state.selected_index);
        match focused {
            Some(PaletteRow::Session { session_key, .. }) => session_key,
            other => panic!("Ctrl+K must focus a session row, got {other:?}"),
        }
    })
    .unwrap()
}

/// Ctrl+K -> Enter, asserting the focused row is `expected` and that Enter opened it.
fn toggle_to(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    view: &Entity<MultibotView>,
    expected: &str,
) {
    assert_eq!(ctrl_k(cx, handle, view), expected);
    cx.update_window(handle, |_, window, cx| {
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.active_modal), ActiveModal::None);
    assert_eq!(active(view, cx).as_deref(), Some(expected));
}

#[gpui_kit::test]
fn ctrl_k_enter_toggles_between_the_last_two_chats(cx: &mut TestAppContext) {
    let (handle, view, _rt, _rx, _shutdown) = setup(cx);
    open(cx, handle, &view, &key("a"));
    open(cx, handle, &view, &key("b"));
    // One Enter per press: a double fire would bounce straight back.
    toggle_to(cx, handle, &view, &key("a"));
    toggle_to(cx, handle, &view, &key("b"));
    toggle_to(cx, handle, &view, &key("a"));
}

#[gpui_kit::test]
fn ctrl_k_focuses_the_chat_left_by_a_workspace_switch(cx: &mut TestAppContext) {
    let (handle, view, _rt, _rx, _shutdown) = setup(cx);
    open(cx, handle, &view, &key("z"));
    open(cx, handle, &view, &key("a"));
    cx.update_window(handle, |_, window, cx| {
        let multi_bot = view
            .read(cx)
            .sidebar_state
            .workspace_store
            .workspaces
            .iter()
            .find(|w| w.name == "Multi Bot")
            .map(|w| w.id.clone())
            .unwrap();
        view.update(cx, |v, cx| {
            v.switch_to_workspace_and_select(multi_bot, WorkspaceView::All, cx)
        });
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(active(&view, cx), Some(key("b")));
    toggle_to(cx, handle, &view, &key("a"));
    toggle_to(cx, handle, &view, &key("b"));
}

#[gpui_kit::test]
fn ctrl_k_enter_toggles_between_a_chat_and_a_room(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    push(cx, &rt, ServerEvent::Rooms { rooms: vec![room()] });
    let room_key = room_session_key(HOST, ROOM);
    open(cx, handle, &view, &key("a"));
    open(cx, handle, &view, &room_key);
    toggle_to(cx, handle, &view, &key("a"));
    toggle_to(cx, handle, &view, &room_key);
}

#[gpui_kit::test]
fn ctrl_k_focuses_the_chat_left_for_a_newly_created_room(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    open(cx, handle, &view, &key("z"));
    open(cx, handle, &view, &key("a"));
    view.update(cx, |v, _| {
        v.rooms.pending_create = Some((HOST.into(), "Launch crew".into()));
    });
    push(cx, &rt, ServerEvent::RoomCreated { room: room() });
    let room_key = room_session_key(HOST, ROOM);
    assert_eq!(active(&view, cx), Some(room_key.clone()));
    toggle_to(cx, handle, &view, &key("a"));
    toggle_to(cx, handle, &view, &room_key);
}

#[gpui_kit::test]
fn ctrl_k_focuses_the_chat_a_new_draft_left(cx: &mut TestAppContext) {
    let (handle, view, rt, _rx, _shutdown) = setup(cx);
    open(cx, handle, &view, &key("z"));
    open(cx, handle, &view, &key("a"));
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(view.read_with(cx, |v, _| v.chat_state.draft_session.is_some()));
    view.update(cx, |v, _| {
        v.selection.pending_spawn_open = true;
        v.selection.pending_spawn_host = Some(HOST.into());
    });
    push(
        cx,
        &rt,
        ServerEvent::SessionSpawned {
            session: make_session("c", AgentKind::Claude, "c", false),
        },
    );
    assert_eq!(active(&view, cx), Some(key("c")));
    toggle_to(cx, handle, &view, &key("a"));
    toggle_to(cx, handle, &view, &key("c"));
}

#[gpui_kit::test]
fn cancelling_a_new_draft_keeps_the_earlier_ctrl_k_target(cx: &mut TestAppContext) {
    let (handle, view, _rt, _rx, _shutdown) = setup(cx);
    open(cx, handle, &view, &key("z"));
    open(cx, handle, &view, &key("a"));
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-t", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::Palette);
        window.press("escape", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).active_modal, ActiveModal::None);
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(active(&view, cx), Some(key("a")));
    toggle_to(cx, handle, &view, &key("z"));
}

#[gpui_kit::test]
fn ctrl_tab_then_ctrl_k_enter_returns_to_the_chat_it_left(cx: &mut TestAppContext) {
    let (handle, view, _rt, _rx, _shutdown) = setup(cx);
    open(cx, handle, &view, &key("a"));
    cx.update_window(handle, |_, window, cx| {
        window.press("ctrl-tab", cx);
        window.render_frame(cx);
    })
    .unwrap();
    let stepped_to = active(&view, cx).unwrap();
    assert_ne!(stepped_to, key("a"));
    toggle_to(cx, handle, &view, &key("a"));
    toggle_to(cx, handle, &view, &stepped_to);
}

#[gpui_kit::test]
fn typing_in_ctrl_k_moves_focus_to_the_top_match(cx: &mut TestAppContext) {
    let (handle, view, _rt, _rx, _shutdown) = setup(cx);
    open(cx, handle, &view, &key("a"));
    open(cx, handle, &view, &key("b"));
    assert_eq!(ctrl_k(cx, handle, &view), key("a"));
    cx.update_window(handle, |_, window, cx| {
        window.press("down", cx);
        window.input("z", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(view.read_with(cx, |v, _| v.palette_state.selected_index), 0);
}
