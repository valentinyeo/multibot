use super::*;
use multibot_proto::MessageRole;

#[test]
fn parses_gfm_pipe_table_with_alignments_escapes_backticks_and_no_outer_pipes() {
    let md = "\
| Name | Code | Score |
|:-----|:----:|------:|
| a\\|b | `x|y` | 100 |
| c | ``p|q`` | 200 |";
    let table = parse_table(md).expect("valid GFM pipe table");
    assert_eq!(table.source, TableSource::Pipe);
    assert_eq!(table.columns, 3);
    assert_eq!(
        table.alignments,
        vec![ColumnAlign::Left, ColumnAlign::Center, ColumnAlign::Right]
    );
    assert_eq!(table.headers, vec!["Name", "Code", "Score"]);
    assert_eq!(table.rows.len(), 2);
    assert_eq!(table.rows[0], vec!["a|b", "`x|y`", "100"]);
    assert_eq!(table.rows[1], vec!["c", "``p|q``", "200"]);

    // No outer pipes
    let bare = "a | b\n---|---\nx | y";
    let bare_table = parse_table(bare).expect("no-outer-pipes GFM table");
    assert_eq!(bare_table.headers, vec!["a", "b"]);
    assert_eq!(bare_table.rows, vec![vec!["x", "y"]]);
}

#[test]
fn ragged_rows_padded_clamped_and_invalid_tables_rejected() {
    let ragged = "\
| H1 | H2 | H3 |
|---|---|---|
| only1 |
| a | b | c | extra |";
    let table = parse_table(ragged).expect("ragged rows normalized");
    assert_eq!(table.rows[0], vec!["only1", "", ""]);
    assert_eq!(table.rows[1], vec!["a", "b", "c"]);

    // < 3 dashes rejected
    assert!(parse_table("| A | B |\n|---|--|\n| 1 | 2 |").is_none());
    // Lone separator without header rejected
    assert!(parse_table("|---|---|\n| 1 | 2 |").is_none());

    // 16 columns accepted, 17 columns rejected
    let hdr16 = (0..16)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join("|");
    let sep16 = (0..16).map(|_| "---").collect::<Vec<_>>().join("|");
    let t16 = parse_table(&format!("|{hdr16}|\n|{sep16}|")).expect("16 cols ok");
    assert_eq!(t16.columns, 16);

    let hdr17 = (0..17)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join("|");
    let sep17 = (0..17).map(|_| "---").collect::<Vec<_>>().join("|");
    assert!(parse_table(&format!("|{hdr17}|\n|{sep17}|")).is_none());
}

#[test]
fn parses_unicode_box_drawing_table_and_multiline_cells() {
    let box_md = "\
┌──────┬───────────┐
│ Host │ Spec      │
├──────┼───────────┤
│ vps1 │ Phone, 4x │
│      │ CPU       │
├──────┼───────────┤
│ vps2 │ 8x CPU    │
└──────┴───────────┘";
    let table = parse_table(box_md).expect("box table should parse");
    assert_eq!(table.source, TableSource::Box);
    assert_eq!(table.columns, 2);
    assert_eq!(table.headers, vec!["Host", "Spec"]);
    assert_eq!(table.rows.len(), 2);
    assert_eq!(table.rows[0], vec!["vps1", "Phone, 4x CPU"]);
    assert_eq!(table.rows[1], vec!["vps2", "8x CPU"]);

    // Unseparated body lines after single header separator become distinct rows
    let simple_box = "\
┌───┬───┐
│ K │ V │
├───┼───┤
│ a │ 1 │
│ b │ 2 │
└───┴───┘";
    let simple = parse_table(simple_box).expect("unseparated rows ok");
    assert_eq!(simple.rows, vec![vec!["a", "1"], vec!["b", "2"]]);

    // Malformed box tables rejected
    assert!(parse_table("┌───┬───┐\n├───┼───┤\n└───┴───┘").is_none());
    assert!(parse_table("┌───┬───┐\n│ A │ B │").is_none());
}

#[test]
fn fenced_code_blocks_exclude_tables() {
    let md = "\
Intro text.

```markdown
| Fake | Table |
|---|---|
| 1 | 2 |
```

~~~
┌───┬───┐
│ X │ Y │
├───┼───┤
│ 1 │ 2 │
└───┴───┘
~~~

````markdown
```
| Still | Fenced |
|---|---|
| a | b |
````

| Real | Table |
|---|---|
| ok | yes |
";
    let extracted = extract_tables_from_markdown(md);
    assert_eq!(extracted.len(), 1);
    assert_eq!(extracted[0].table.headers, vec!["Real", "Table"]);
    assert_eq!(extracted[0].table.rows, vec![vec!["ok", "yes"]]);
}

#[test]
fn target_selector_most_visible_nearest_and_latest_fallback() {
    assert_eq!(select_table_for_expand(0.0, 500.0, &[]), None);

    // Most visible wins; ties break to later table.
    let visible = vec![
        TableViewportCandidate {
            index: 0,
            top: 0.0,
            bottom: 100.0,
        },
        TableViewportCandidate {
            index: 1,
            top: 200.0,
            bottom: 400.0,
        },
        TableViewportCandidate {
            index: 2,
            top: 300.0,
            bottom: 500.0,
        },
    ];
    assert_eq!(select_table_for_expand(0.0, 500.0, &visible), Some(2));

    // Nearest off-screen wins; ties break to later table.
    let offscreen = vec![
        TableViewportCandidate {
            index: 0,
            top: 0.0,
            bottom: 100.0,
        },
        TableViewportCandidate {
            index: 1,
            top: 600.0,
            bottom: 700.0,
        },
    ];
    assert_eq!(select_table_for_expand(200.0, 500.0, &offscreen), Some(1));

    // find_latest_table_in_messages picks latest table across messages.
    let msgs = vec![
        ChatMessage {
            id: "m1".into(),
            role: MessageRole::Assistant,
            text: "| First | Val |\n|---|---|\n| 1 | 2 |".into(),
            ..Default::default()
        },
        ChatMessage {
            id: "m2".into(),
            role: MessageRole::Assistant,
            text: "| Second | Val |\n|---|---|\n| 3 | 4 |".into(),
            ..Default::default()
        },
    ];
    let latest = find_latest_table_in_messages(&msgs).unwrap();
    assert_eq!(latest.headers, vec!["Second", "Val"]);
}

#[test]
fn unclosed_backtick_does_not_swallow_pipe_table_columns() {
    // Body row unclosed backtick
    let md_body = "| Key | Value |\n|---|---|\n| it's `raw | 42 |";
    let t_body = parse_table(md_body).expect("body row unclosed backtick must parse");
    assert_eq!(t_body.headers, vec!["Key", "Value"]);
    assert_eq!(t_body.rows, vec![vec!["it's `raw", "42"]]);

    // Header row unclosed backtick
    let md_header = "| `Key | Value |\n|---|---|\n| a | b |";
    let t_header = parse_table(md_header).expect("header row unclosed backtick must parse");
    assert_eq!(t_header.headers, vec!["`Key", "Value"]);
    assert_eq!(t_header.rows, vec![vec!["a", "b"]]);

    // Closed code spans containing pipes still stay intact
    let md_closed = "| Expr | Out |\n|---|---|\n| ``a`b|c`` | ok |";
    let t_closed = parse_table(md_closed).expect("closed multi-backtick span must parse");
    assert_eq!(t_closed.rows, vec![vec!["``a`b|c``", "ok"]]);
}

#[test]
fn rejects_malformed_empty_pipe_table() {
    assert!(parse_table("|\n|---|").is_none());
    assert!(parse_table("| |\n|---|").is_none());
    assert!(parse_table("| | |\n|---|---|").is_none());
    // Empty header WITH real data rows remains valid
    let with_rows = parse_table("| | |\n|---|---|\n| a | b |").expect("rows present");
    assert_eq!(with_rows.rows, vec![vec!["a", "b"]]);
}

#[test]
fn cross_column_unclosed_backticks_do_not_swallow_columns_while_preserving_closed_spans() {
    // 1. 2-col header with unclosed backticks in both columns
    let t_hdr = parse_table("| `a | `b |\n|---|---|\n| 1 | 2 |")
        .expect("2-col header with cross-column unclosed backticks must parse");
    assert_eq!(t_hdr.headers, vec!["`a", "`b"]);
    assert_eq!(t_hdr.rows, vec![vec!["1", "2"]]);

    // 2. 2-col body row with unclosed backticks in both columns
    let t_body2 = parse_table("| Key | Value |\n|---|---|\n| `a | `b |")
        .expect("2-col body with cross-column unclosed backticks must parse");
    assert_eq!(t_body2.headers, vec!["Key", "Value"]);
    assert_eq!(t_body2.rows, vec![vec!["`a", "`b"]]);

    // 3. 3-col body row with unclosed backticks in col 1 and col 3
    let t_body3 = parse_table("| C1 | C2 | C3 |\n|---|---|---|\n| `a | middle | `c |")
        .expect("3-col body with cross-column unclosed backticks must parse");
    assert_eq!(t_body3.headers, vec!["C1", "C2", "C3"]);
    assert_eq!(t_body3.rows, vec![vec!["`a", "middle", "`c"]]);

    // 4. Closed single-backtick code span containing `|` preserved
    let t_closed1 = parse_table("| Key | Value |\n|---|---|\n| `a|b` | ok |")
        .expect("closed single-backtick code span with pipe must stay intact");
    assert_eq!(t_closed1.rows, vec![vec!["`a|b`", "ok"]]);

    // 5. Closed multi-backtick code span containing `|` preserved
    let t_closed2 = parse_table("| Key | Value |\n|---|---|\n| ``a`b|c`` | ok |")
        .expect("closed multi-backtick code span with pipe must stay intact");
    assert_eq!(t_closed2.rows, vec![vec!["``a`b|c``", "ok"]]);

    // 6. Single unclosed backtick preserved
    let t_single = parse_table("| Key | Value |\n|---|---|\n| it's `raw | 42 |")
        .expect("single unclosed backtick must parse");
    assert_eq!(t_single.rows, vec![vec!["it's `raw", "42"]]);
}

#[test]
fn pipe_table_backtick_cell_start_detection_all_cases() {
    // 1. Ragged 2-col row with valid closed code span containing `|`
    let t1 =
        parse_table("| C1 | C2 |\n|---|---|\n| `a|b` |").expect("case 1: ragged closed code span");
    assert_eq!(t1.rows, vec![vec!["`a|b`", ""]]);

    // 2. Ragged 3-col row with cross-column unclosed backticks
    let t2 = parse_table("| C1 | C2 | C3 |\n|---|---|---|\n| `a | `b |")
        .expect("case 2: ragged cross-column unclosed backticks");
    assert_eq!(t2.rows, vec![vec!["`a", "`b", ""]]);

    // 3. Mixed closed code span with `|` + cross-column unclosed backticks
    let t3 = parse_table("| C1 | C2 | C3 |\n|---|---|---|\n| `x|y` | `a | `b |")
        .expect("case 3: closed then cross-column unclosed");
    assert_eq!(t3.rows, vec![vec!["`x|y`", "`a", "`b"]]);

    // 4. Cross-column unclosed backticks BEFORE closed code span with `|`
    let t4 = parse_table("| C1 | C2 | C3 | C4 |\n|---|---|---|---|\n| `a | `b | `x|y` | ok |")
        .expect("case 4: unclosed before closed");
    assert_eq!(t4.rows, vec![vec!["`a", "`b", "`x|y`", "ok"]]);

    // 5. Header row with cross-column unclosed backticks
    let t5 = parse_table("| `a | `b |\n|---|---|\n| 1 | 2 |")
        .expect("case 5: header cross-column unclosed");
    assert_eq!(t5.headers, vec!["`a", "`b"]);
    assert_eq!(t5.rows, vec![vec!["1", "2"]]);

    // 6. 2-col body with cross-column unclosed backticks
    let t6 = parse_table("| Key | Value |\n|---|---|\n| `a | `b |")
        .expect("case 6: 2-col body unclosed");
    assert_eq!(t6.rows, vec![vec!["`a", "`b"]]);

    // 7. 3-col body with unclosed backticks in col 1 and col 3
    let t7 = parse_table("| C1 | C2 | C3 |\n|---|---|---|\n| `a | middle | `c |")
        .expect("case 7: 3-col non-adjacent unclosed");
    assert_eq!(t7.rows, vec![vec!["`a", "middle", "`c"]]);

    // 8. Closed single-backtick code span containing `|`
    let t8 = parse_table("| Key | Value |\n|---|---|\n| `a|b` | ok |")
        .expect("case 8: closed single-backtick span");
    assert_eq!(t8.rows, vec![vec!["`a|b`", "ok"]]);

    // 9. Closed double-backtick code span containing single backtick and `|`
    let t9 = parse_table("| Key | Value |\n|---|---|\n| ``a`b|c`` | ok |")
        .expect("case 9: closed double-backtick span");
    assert_eq!(t9.rows, vec![vec!["``a`b|c``", "ok"]]);

    // 10. Closed code span with spaces around `|`
    let t10 = parse_table("| Key | Value |\n|---|---|\n| `foo | bar` | ok |")
        .expect("case 10: spaced pipe inside closed code span");
    assert_eq!(t10.rows, vec![vec!["`foo | bar`", "ok"]]);

    // 11. Escaped pipes outside code spans
    let t11 = parse_table("| Key | Value |\n|---|---|\n| a\\|b | c\\|d |")
        .expect("case 11: escaped pipes");
    assert_eq!(t11.rows, vec![vec!["a|b", "c|d"]]);

    // 12. No-outer-pipes cross-column unclosed backticks
    let t12 = parse_table("`a | `b\n---|---\n1 | 2")
        .expect("case 12: no outer pipes cross-column unclosed");
    assert_eq!(t12.headers, vec!["`a", "`b"]);
    assert_eq!(t12.rows, vec![vec!["1", "2"]]);

    // Bonus edge cases: code spans containing/ending with `|` and unclosed followed by closed
    let t13 =
        parse_table("| Key | Value |\n|---|---|\n| `|` | ok |\n| `foo|` | ok |\n| `a | `b` |")
            .expect("bonus edge cases");
    assert_eq!(
        t13.rows,
        vec![vec!["`|`", "ok"], vec!["`foo|`", "ok"], vec!["`a", "`b`"],]
    );
}

#[test]
fn pipe_table_code_spans_ending_with_pipe_followed_by_prose_or_punctuation() {
    // 1. Single `|` code span followed by prose
    let t1 = parse_table("| Op | Desc |\n|---|---|\n| `|` operator | bitwise OR |")
        .expect("single pipe code span followed by prose");
    assert_eq!(t1.rows, vec![vec!["`|` operator", "bitwise OR"]]);

    // 2. Double `||` code span followed by prose
    let t2 = parse_table("| Op | Desc |\n|---|---|\n| `||` operator | logical OR |")
        .expect("double pipe code span followed by prose");
    assert_eq!(t2.rows, vec![vec!["`||` operator", "logical OR"]]);

    // 3. Multi-char code span ending with `|` followed by prose
    let t3 = parse_table("| Op | Desc |\n|---|---|\n| `foo|` note | desc |")
        .expect("code span ending in pipe followed by prose");
    assert_eq!(t3.rows, vec![vec!["`foo|` note", "desc"]]);

    // 4. Parenthesized `|` code span
    let t4 = parse_table("| Op | Desc |\n|---|---|\n| (`|`) | bitwise OR |")
        .expect("parenthesized pipe code span");
    assert_eq!(t4.rows, vec![vec!["(`|`)", "bitwise OR"]]);

    // 5. Comma-separated code spans starting with `|`
    let t5 = parse_table("| Op | Desc |\n|---|---|\n| `|`, `&&` | shell ops |")
        .expect("comma-separated pipe code span");
    assert_eq!(t5.rows, vec![vec!["`|`, `&&`", "shell ops"]]);

    // 6. Double-backtick `|` code span followed by prose
    let t6 = parse_table("| Op | Desc |\n|---|---|\n| ``|`` operator | bitwise OR |")
        .expect("double-backtick pipe code span followed by prose");
    assert_eq!(t6.rows, vec![vec!["``|`` operator", "bitwise OR"]]);

    // 7. Header containing `|` code span followed by prose
    let t7 = parse_table("| `|` op | Desc |\n|---|---|\n| 1 | 2 |")
        .expect("header with pipe code span followed by prose");
    assert_eq!(t7.headers, vec!["`|` op", "Desc"]);
    assert_eq!(t7.rows, vec![vec!["1", "2"]]);

    // 8. Bold-wrapped `|` code span
    let t8 = parse_table("| Op | Desc |\n|---|---|\n| **`|`** | bold bitwise OR |")
        .expect("bold-wrapped pipe code span");
    assert_eq!(t8.rows, vec![vec!["**`|`**", "bold bitwise OR"]]);

    // 9. Slash-joined `|` and `&` code spans
    let t9 = parse_table("| Op | Desc |\n|---|---|\n| `|`/`&` | bitwise ops |")
        .expect("slash-joined pipe code spans");
    assert_eq!(t9.rows, vec![vec!["`|`/`&`", "bitwise ops"]]);

    // 10. Hyphen-joined `|` code span
    let t10 = parse_table("| Op | Desc |\n|---|---|\n| `|`-delimited | csv alt |")
        .expect("hyphen-joined pipe code span");
    assert_eq!(t10.rows, vec![vec!["`|`-delimited", "csv alt"]]);

    // 11. Quoted `|` code span
    let t11 = parse_table("| Op | Desc |\n|---|---|\n| \"`|`\" | quoted OR |")
        .expect("quoted pipe code span");
    assert_eq!(t11.rows, vec![vec!["\"`|`\"", "quoted OR"]]);

    // 12. Non-ASCII em-dash-followed `|` code span
    let t12 = parse_table("| Op | Desc |\n|---|---|\n| `|`—or | unicode |")
        .expect("em-dash-followed pipe code span");
    assert_eq!(t12.rows, vec![vec!["`|`—or", "unicode"]]);
}
