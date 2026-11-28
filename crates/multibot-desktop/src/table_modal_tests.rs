use super::*;

#[test]
fn modal_state_scroll_clamping_keyboard_and_wheel() {
    let headers = (0..12)
        .map(|i| format!("Wide_Column_{i}"))
        .collect::<Vec<_>>();
    let rows = (0..40)
        .map(|r| {
            (0..12)
                .map(|c| format!("table-cell-value-{r}-{c}"))
                .collect()
        })
        .collect();
    let table = ParsedTable {
        source: TableSource::Pipe,
        columns: 12,
        alignments: vec![ColumnAlign::Left; 12],
        headers,
        rows,
        raw_markdown: String::new(),
    };

    let mut state = TableModalState::default();
    assert!(!state.is_open());
    state.open_table(table, "Wide Table");
    assert!(state.is_open());
    assert_eq!(state.scroll, TableScroll { x: 0, y: 0 });

    // Vertical scroll down, page down, end, home
    let cmd = state.handle_key_command("down", DEFAULT_MODAL_LINE_STEP);
    assert!(state.apply_command(cmd));
    assert_eq!(state.scroll.y, DEFAULT_MODAL_LINE_STEP);

    let cmd_end = state.handle_key_command("end", DEFAULT_MODAL_LINE_STEP);
    assert!(state.apply_command(cmd_end));
    assert_eq!(state.scroll.y, (state.content_h - state.view_h).max(0));

    let cmd_home = state.handle_key_command("home", DEFAULT_MODAL_LINE_STEP);
    assert!(state.apply_command(cmd_home));
    assert_eq!(state.scroll.y, 0);

    // Horizontal scroll right / left + Shift+Wheel
    let cmd_right = state.handle_key_command("right", DEFAULT_MODAL_LINE_STEP);
    assert!(state.apply_command(cmd_right));
    assert!(state.scroll.x > 0);

    assert!(state.handle_wheel(0.0, -2.0, true, DEFAULT_MODAL_LINE_STEP));
    let after_shift_wheel = state.scroll.x;
    assert!(after_shift_wheel > DEFAULT_MODAL_LINE_STEP);

    // Escape closes cleanly
    let cmd_esc = state.handle_key_command("escape", DEFAULT_MODAL_LINE_STEP);
    assert_eq!(cmd_esc, TableModalCommand::Close);
    assert!(state.apply_command(cmd_esc));
    assert!(!state.is_open());
}
