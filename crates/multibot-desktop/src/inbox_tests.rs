use super::*;
use gpui_kit::{AppContext, Entity, TestAppContext, WindowOptions, test::TestWindowExt};
use multibot_proto::{AgentKind, SessionSummary};
use std::sync::Arc;

fn sample_splits() -> Vec<InboxSplit> {
    vec![
        InboxSplit::Frequent,
        InboxSplit::All,
        InboxSplit::Favorites,
        InboxSplit::Workspace("general".into()),
    ]
}

fn sample_keys() -> Vec<String> {
    vec![
        "local:claude:s1".into(),
        "local:codex:s2".into(),
        "local:antigravity:s3".into(),
    ]
}

#[test]
fn inbox_clamped_rows_clamped_hl_and_wrapped_tab() {
    let mut st = InboxState::default();
    let splits = sample_splits();
    let keys = sample_keys();
    let none = Modifiers::default();

    // j/k clamp at boundaries
    assert_eq!(
        st.handle_key("k", None, none, 1000, &splits, &keys),
        InboxKeyOutcome::Handled
    );
    assert_eq!(st.selected_row, 0);
    st.handle_key("j", None, none, 1000, &splits, &keys);
    st.handle_key("j", None, none, 1000, &splits, &keys);
    st.handle_key("j", None, none, 1000, &splits, &keys);
    assert_eq!(st.selected_row, 2);
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    st.handle_key("k", None, alt, 1000, &splits, &keys);
    assert_eq!(st.selected_row, 1);
    st.handle_key("j", None, alt, 1000, &splits, &keys);
    assert_eq!(st.selected_row, 2);

    // h/l clamp splits
    st.active_split = InboxSplit::Frequent;
    st.handle_key("left", None, none, 1000, &splits, &keys);
    assert_eq!(st.active_split, InboxSplit::Frequent);
    st.handle_key("right", None, none, 1000, &splits, &keys);
    assert_eq!(st.active_split, InboxSplit::All);
    st.handle_key("right", None, none, 1000, &splits, &keys);
    st.handle_key("right", None, none, 1000, &splits, &keys);
    st.handle_key("right", None, none, 1000, &splits, &keys);
    assert_eq!(st.active_split, InboxSplit::Workspace("general".into()));

    // Tab wraps forward, Shift+Tab wraps backward
    st.handle_key("tab", None, none, 1000, &splits, &keys);
    assert_eq!(st.active_split, InboxSplit::Frequent);
    st.handle_key(
        "tab",
        None,
        Modifiers {
            shift: true,
            ..Default::default()
        },
        1000,
        &splits,
        &keys,
    );
    assert_eq!(st.active_split, InboxSplit::Workspace("general".into()));
}

#[test]
fn inbox_gg_600ms_window_and_shift_g_jump() {
    let mut st = InboxState::default();
    let splits = sample_splits();
    let keys = sample_keys();
    let none = Modifiers::default();

    // G jumps to bottom
    st.handle_key(
        "g",
        Some("G"),
        Modifiers {
            shift: true,
            ..Default::default()
        },
        1000,
        &splits,
        &keys,
    );
    assert_eq!(st.selected_row, 2);

    // Single g starts timer; >600ms does NOT jump to top
    st.handle_key("g", Some("g"), none, 1000, &splits, &keys);
    assert_eq!(st.selected_row, 2);
    st.handle_key("g", Some("g"), none, 1601, &splits, &keys);
    assert_eq!(st.selected_row, 2);

    // Second g within 600ms jumps to top
    st.handle_key("g", Some("g"), none, 2201, &splits, &keys);
    assert_eq!(st.selected_row, 0);

    // Intervening key cancels pending g
    st.selected_row = 2;
    st.handle_key("g", Some("g"), none, 3000, &splits, &keys);
    st.handle_key("j", Some("j"), none, 3100, &splits, &keys);
    st.handle_key("g", Some("g"), none, 3200, &splits, &keys);
    assert_eq!(st.selected_row, 2);
}

#[test]
fn inbox_actions_digits_enter_waiting_undo_unread_f2_filter_and_escape() {
    let mut st = InboxState::default();
    let splits = sample_splits();
    let keys = sample_keys();
    let none = Modifiers::default();

    // Direct digit jump
    st.handle_key("2", Some("2"), none, 1000, &splits, &keys);
    assert_eq!(st.selected_row, 1);

    // Enter arms step order and emits OpenSession
    assert_eq!(
        st.handle_key("enter", None, none, 1000, &splits, &keys),
        InboxKeyOutcome::OpenSession("local:codex:s2".into())
    );
    assert_eq!(st.step_order, keys);
    assert_eq!(st.step_index, Some(1));

    // e / z / u / Ctrl+Shift+U / F2
    assert_eq!(
        st.handle_key("e", Some("e"), none, 1000, &splits, &keys),
        InboxKeyOutcome::MarkWaiting("local:codex:s2".into())
    );
    assert_eq!(
        st.handle_key("z", Some("z"), none, 1000, &splits, &keys),
        InboxKeyOutcome::UndoWaiting
    );
    assert_eq!(
        st.handle_key("u", Some("u"), none, 1000, &splits, &keys),
        InboxKeyOutcome::ToggleUnread("local:codex:s2".into())
    );
    assert_eq!(
        st.handle_key(
            "u",
            None,
            Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            1000,
            &splits,
            &keys
        ),
        InboxKeyOutcome::ToggleUnreadOnly
    );
    assert_eq!(
        st.handle_key("f2", None, none, 1000, &splits, &keys),
        InboxKeyOutcome::StartRename("local:codex:s2".into())
    );

    // `/` opens and focuses the search bar, typing appends, Esc closes/clears, second Esc closes Inbox
    assert!(!st.inbox_search_open, "Inbox search starts hidden");
    st.handle_key("/", Some("/"), none, 1000, &splits, &keys);
    assert!(st.filter_focused);
    assert!(st.inbox_search_open);
    st.handle_key("a", Some("a"), none, 1000, &splits, &keys);
    assert_eq!(st.filter_query, "a");
    assert_eq!(
        st.handle_key("escape", None, none, 1000, &splits, &keys),
        InboxKeyOutcome::Handled
    );
    assert!(!st.filter_focused);
    assert!(!st.inbox_search_open);
    assert!(st.filter_query.is_empty());
    assert_eq!(
        st.handle_key("escape", None, none, 1000, &splits, &keys),
        InboxKeyOutcome::CloseInbox
    );
}

#[test]
fn inbox_ctrl_f_opens_search_and_esc_closes_even_with_empty_query() {
    let mut st = InboxState::default();
    let splits = sample_splits();
    let keys = sample_keys();
    let none = Modifiers::default();

    assert!(!st.inbox_search_open);

    // Ctrl+F opens and focuses the search bar
    assert_eq!(
        st.handle_key(
            "f",
            Some("f"),
            Modifiers {
                control: true,
                ..Default::default()
            },
            1000,
            &splits,
            &keys
        ),
        InboxKeyOutcome::Handled
    );
    assert!(st.inbox_search_open);
    assert!(st.filter_focused);

    // Esc with an EMPTY query still closes the bar and keeps Inbox open
    assert_eq!(
        st.handle_key("escape", None, none, 1000, &splits, &keys),
        InboxKeyOutcome::Handled
    );
    assert!(!st.inbox_search_open);
    assert!(!st.filter_focused);
    assert!(st.filter_query.is_empty());

    // Esc again closes Inbox
    assert_eq!(
        st.handle_key("escape", None, none, 1000, &splits, &keys),
        InboxKeyOutcome::CloseInbox
    );

    // A query typed then blurred (state left from a filter) still counts as visible
    st.filter_query = "multi".into();
    assert!(st.is_search_visible());
    assert!(st.close_search());
    assert!(st.filter_query.is_empty());
    assert!(!st.is_search_visible());
}

#[test]
fn inbox_gg_rejects_clock_regression_and_up_clamps_shrunk_list_and_hl_recovers_vanished_split() {
    let mut st = InboxState::default();
    let splits = sample_splits();
    let keys = sample_keys();
    let none = Modifiers::default();

    // 1. gg rejects backward clock step (now_ms < prev)
    st.selected_row = 2;
    st.handle_key("g", Some("g"), none, 10_000, &splits, &keys);
    st.handle_key("g", Some("g"), none, 2_000, &splits, &keys);
    assert_eq!(st.selected_row, 2);
    assert_eq!(st.last_g_press_ms, Some(2_000));
    // Second g within 600ms of 2_000 succeeds
    st.handle_key("g", Some("g"), none, 2_500, &splits, &keys);
    assert_eq!(st.selected_row, 0);

    // 2. Stale selected_row after list shrinks moves immediately on first k / Up
    st.selected_row = 2;
    let shrunk = vec![keys[0].clone(), keys[1].clone()]; // max_idx = 1
    st.handle_key("k", Some("k"), none, 3_000, &splits, &shrunk);
    assert_eq!(st.selected_row, 0);

    // Also in filter mode
    st.filter_focused = true;
    st.selected_row = 5;
    st.handle_key("up", None, none, 3_100, &splits, &shrunk);
    assert_eq!(st.selected_row, 0);
    st.filter_focused = false;

    // 3. h / l recover to visible_splits[0] when active_split vanished
    st.active_split = InboxSplit::Workspace("snoozed-ws".into());
    st.selected_row = 2;
    st.handle_key("left", None, none, 3_200, &splits, &keys);
    assert_eq!(st.active_split, splits[0]);
    assert_eq!(st.selected_row, 0);

    st.active_split = InboxSplit::Workspace("deleted-ws".into());
    st.selected_row = 2;
    st.handle_key("right", None, none, 3_300, &splits, &keys);
    assert_eq!(st.active_split, splits[0]);
    assert_eq!(st.selected_row, 0);
}

#[test]
fn frozen_order_keeps_rows_in_place_and_counts_held_back_updates() {
    let row = |key: &str| InboxRow {
        due_reminder: false,
        reminder_note: None,
        session_key: key.into(),
        session_id: key.into(),
        host: "local".into(),
        agent: AgentKind::Claude,
        title: key.into(),
        cwd: None,
        preview: None,
        workspace_id: "general".into(),
        workspace_name: "General".into(),
        workspace_position: 0,
        needs_you: false,
        unread: false,
        working: false,
        subworker_count: 0,
        waiting_for_permission: false,
        favorite: false,
        last_activity_ms: 0,
        last_visit_ms: 0,
        sort_ms: 0,
        frequent_key_ms: 0,
    };
    let frozen: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
    let keys = |rows: &[InboxRow]| {
        rows.iter()
            .map(|r| r.session_key.clone())
            .collect::<Vec<_>>()
    };

    // Same order: nothing to refresh.
    let (rows, updates) = apply_frozen_order(["a", "b", "c", "d"].map(row).to_vec(), &frozen);
    assert_eq!(keys(&rows), frozen);
    assert_eq!(updates, 0);

    // `d` jumped to the top live: it stays put and counts as one update.
    let (rows, updates) = apply_frozen_order(["d", "a", "b", "c"].map(row).to_vec(), &frozen);
    assert_eq!(keys(&rows), frozen);
    assert_eq!(updates, 1);

    // `b` left (marked Done) and `e` woke up: `b` drops out, `e` waits at the bottom.
    let (rows, updates) = apply_frozen_order(["e", "a", "c", "d"].map(row).to_vec(), &frozen);
    assert_eq!(keys(&rows), ["a", "c", "d", "e"]);
    assert_eq!(updates, 1);
}

#[test]
fn inbox_r_refreshes_order_only_outside_search_and_rename() {
    let mut st = InboxState::default();
    let splits = sample_splits();
    let keys = sample_keys();
    let none = Modifiers::default();
    assert_eq!(
        st.handle_key("r", Some("r"), none, 1_000, &splits, &keys),
        InboxKeyOutcome::RefreshOrder
    );
    st.open_search();
    assert_eq!(
        st.handle_key("r", Some("r"), none, 1_000, &splits, &keys),
        InboxKeyOutcome::Handled
    );
    assert_eq!(st.filter_query, "r");
}

#[path = "inbox/interaction_tests.rs"]
mod interaction;
#[path = "inbox/layout_tests.rs"]
mod layout;
