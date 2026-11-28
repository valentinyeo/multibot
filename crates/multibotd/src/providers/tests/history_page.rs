use super::*;

#[test]
fn missing_history_is_empty_for_every_agent_but_other_io_errors_survive() {
    let home = unique_temp_dir("missing-history");
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
        AgentKind::Shell,
    ] {
        let path = home.join(format!("absent/{agent:?}.jsonl"));
        for before in [None, Some(100)] {
            let page = read_history_page(agent, &path, before, None, None, Some("stale")).unwrap();
            assert!(page.messages.is_empty(), "{agent:?}");
            assert!(page.todos.is_empty());
            assert_eq!(
                (page.oldest_offset, page.latest_offset, page.file_size),
                (0, 0, 0)
            );
            assert!(!page.has_more);
        }
        assert!(read_history_page(agent, &home, None, None, None, None).is_err());
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn bounded_pagination_utf8_boundaries_and_known_probe() {
    let dir = unique_temp_dir("pagination");
    let path = dir.join("chat.jsonl");
    let mut content = String::new();
    for i in 0..30 {
        content.push_str(&format!(
            r#"{{"type":"user","uuid":"u{i}","timestamp":"2026-11-26T10:00:{:02}Z","message":{{"content":"Message {i} 🚀 日本語 payload padding for boundary test"}}}}"#,
            i % 60
        ));
        content.push('\n');
    }
    fs::write(&path, &content).unwrap();

    let mut collected = Vec::new();
    let mut before: Option<u64> = None;
    let mut probe: Option<String> = None;
    let mut pages = 0usize;

    loop {
        let page = read_history_page(
            AgentKind::Claude,
            &path,
            before,
            Some(512),
            None,
            probe.as_deref(),
        )
        .unwrap();
        pages += 1;
        assert!(pages <= 30, "pagination did not terminate");
        assert_eq!(page.probe_sha256.len(), 64);

        // Prepend older page messages
        let mut combined = page.messages;
        combined.extend(collected);
        collected = combined;

        if !page.has_more {
            assert_eq!(page.oldest_offset, 0);
            break;
        }
        assert!(page.oldest_offset > 0);
        before = Some(page.oldest_offset);
        let mut f = File::open(&path).unwrap();
        probe = Some(compute_probe_sha256(&mut f, page.oldest_offset).unwrap());
    }

    assert!(pages >= 3);
    assert_eq!(collected.len(), 30);
    for (i, msg) in collected.iter().enumerate() {
        assert_eq!(msg.id, format!("u{i}"));
        assert!(msg.text.contains("🚀 日本語"));
    }

    // Stale known_probe with before_offset falls back safely to fresh tail
    let fallback = read_history_page(
        AgentKind::Claude,
        &path,
        Some(500),
        Some(512),
        None,
        Some("0000000000000000000000000000000000000000000000000000000000000000"),
    )
    .unwrap();
    assert_eq!(fallback.latest_offset, content.len() as u64);
    assert_eq!(fallback.messages.last().unwrap().id, "u29");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn giant_single_line_doubles_window_without_stalling() {
    let dir = unique_temp_dir("giant-line");
    let path = dir.join("giant.jsonl");
    let big = "x".repeat(12_000);
    let line = format!(
        r#"{{"type":"user","uuid":"big1","timestamp":"2026-11-26T10:00:00Z","message":{{"content":"{big}"}}}}"#
    );
    fs::write(&path, format!("{line}\n")).unwrap();

    let page = read_history_page(AgentKind::Claude, &path, None, Some(1024), None, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].id, "big1");
    assert_eq!(page.oldest_offset, 0);
    assert!(!page.has_more);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_history_page_never_stalls_on_line_exceeding_hard_max_bytes() {
    let dir = unique_temp_dir("giant-5mb");
    let path = dir.join("giant5m.jsonl");

    let line1 =
        "{\"type\":\"user\",\"uuid\":\"small1\",\"message\":{\"content\":\"before giant\"}}\n";
    assert_eq!(line1.len(), 69);

    // ~5.2 MiB line (> HARD_HISTORY_MAX_BYTES = 4 MiB)
    let mut line2 = String::with_capacity(5_200_128);
    line2.push_str(r#"{"type":"user","uuid":"giant5m","message":{"content":""#);
    for _ in 0..2_600_000 {
        line2.push_str("x ");
    }
    line2.push_str("\"}}\n");
    let total_size = (line1.len() + line2.len()) as u64;
    assert!(line2.len() > HARD_HISTORY_MAX_BYTES);

    {
        let mut f = File::create(&path).unwrap();
        f.write_all(line1.as_bytes()).unwrap();
        f.write_all(line2.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    // Page 1: must advance strictly past the >4 MiB line to offset 69 (NOT stall at total_size!)
    let page1 = read_history_page(
        AgentKind::Claude,
        &path,
        None,
        Some(DEFAULT_HISTORY_MAX_BYTES),
        None,
        None,
    )
    .unwrap();
    assert_eq!(page1.oldest_offset, 69);
    assert!(page1.oldest_offset < total_size);
    assert!(page1.has_more);

    // Page 2: paginating before offset 69 reaches line 1 (`small1`) cleanly
    let page2 = read_history_page(
        AgentKind::Claude,
        &path,
        Some(page1.oldest_offset),
        Some(DEFAULT_HISTORY_MAX_BYTES),
        None,
        None,
    )
    .unwrap();
    assert_eq!(page2.oldest_offset, 0);
    assert!(!page2.has_more);
    assert_eq!(page2.messages.len(), 1);
    assert_eq!(page2.messages[0].id, "small1");
    assert_eq!(page2.messages[0].text, "before giant");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_header_lines_bounded_handles_eof_exact_64kib_truncation_crlf_and_invalid_utf8() {
    let dir = unique_temp_dir("header-bounded");

    // 1. Small file without trailing '\n'
    let p_small = dir.join("small.jsonl");
    fs::write(&p_small, "line1\nline2_no_nl").unwrap();
    assert_eq!(
        read_header_lines_bounded(&p_small, 10),
        vec!["line1", "line2_no_nl"]
    );
    assert_eq!(read_header_lines_bounded(&p_small, 1), vec!["line1"]);
    assert!(read_header_lines_bounded(&p_small, 0).is_empty());

    // 2. Exact 64 KiB file without trailing '\n' -> complete, not dropped
    let p_exact = dir.join("exact_64k.jsonl");
    let prefix_line = "first_line\n";
    let rem = SUMMARY_HEADER_SCAN_BYTES - prefix_line.len();
    let exact_body = format!("{prefix_line}{}", "a".repeat(rem));
    assert_eq!(exact_body.len(), SUMMARY_HEADER_SCAN_BYTES);
    fs::write(&p_exact, &exact_body).unwrap();
    let exact_lines = read_header_lines_bounded(&p_exact, 10);
    assert_eq!(exact_lines.len(), 2);
    assert_eq!(exact_lines[0], "first_line");
    assert_eq!(exact_lines[1].len(), rem);

    // 3. 64 KiB + 1 byte file -> truncated final line dropped, line 1 preserved
    let p_over = dir.join("over_64k.jsonl");
    let over_body = format!("{prefix_line}{}", "b".repeat(rem + 1));
    assert_eq!(over_body.len(), SUMMARY_HEADER_SCAN_BYTES + 1);
    fs::write(&p_over, &over_body).unwrap();
    assert_eq!(read_header_lines_bounded(&p_over, 10), vec!["first_line"]);

    // 4. Single >64 KiB line with no '\n' in first 64 KiB -> returns empty Vec
    let p_single_over = dir.join("single_over_64k.jsonl");
    fs::write(&p_single_over, "c".repeat(SUMMARY_HEADER_SCAN_BYTES + 100)).unwrap();
    assert!(read_header_lines_bounded(&p_single_over, 10).is_empty());

    // 5. Invalid UTF-8 bytes in line #1 followed by valid line #2 + CRLF lines
    let p_utf8_crlf = dir.join("utf8_crlf.jsonl");
    let mut raw = Vec::new();
    raw.extend_from_slice(b"bad_\xff\xfe_line\r\n");
    raw.extend_from_slice(b"{\"ok\":true}\r\n");
    fs::write(&p_utf8_crlf, &raw).unwrap();
    let lines = read_header_lines_bounded(&p_utf8_crlf, 10);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("bad_") && lines[0].contains("_line"));
    assert!(!lines[0].ends_with('\r'));
    assert_eq!(lines[1], r#"{"ok":true}"#);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn extract_header_meta_bounded_with_5mib_second_line_across_all_providers() {
    let dir = unique_temp_dir("header-5mib-all");
    let filler = "x".repeat(5 * 1024 * 1024);

    // Claude: line #1 has cwd + user title + model, line #2 is 5 MiB
    let claude_path = dir.join("claude_5mib.jsonl");
    let claude_body = format!(
        "{{\"type\":\"user\",\"cwd\":\"/srv/claude-app\",\"message\":{{\"role\":\"user\",\"content\":\"Fix Claude header\"}}}}\n{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":\"{filler}\"}}}}\n"
    );
    fs::write(&claude_path, claude_body).unwrap();
    let claude_meta = ClaudeProvider.extract_header_meta(&claude_path);
    assert_eq!(claude_meta.cwd.as_deref(), Some("/srv/claude-app"));
    assert_eq!(claude_meta.title_hint.as_deref(), Some("Fix Claude header"));

    // Codex: line #1 has session_meta (id/cwd/model), line #2 is 5 MiB
    let codex_path = dir.join("rollout-2026-11-26-codex-sid.jsonl");
    let codex_body = format!(
        "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-5mib-1\",\"cwd\":\"/srv/codex-app\",\"model\":\"gpt-5-codex\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"{filler}\"}}}}\n"
    );
    fs::write(&codex_path, codex_body).unwrap();
    let codex_meta = CodexProvider.extract_header_meta(&codex_path);
    assert_eq!(codex_meta.session_id_hint.as_deref(), Some("codex-5mib-1"));
    assert_eq!(codex_meta.cwd.as_deref(), Some("/srv/codex-app"));
    assert_eq!(codex_meta.model.as_deref(), Some("gpt-5-codex"));

    // Antigravity: line #1 has multibot_meta, line #2 is 5 MiB
    let agy_path = dir.join("agy_5mib.history.jsonl");
    let agy_body = format!(
        "{{\"type\":\"multibot_meta\",\"session_id\":\"agy-5mib-1\",\"cwd\":\"/srv/agy-app\",\"title\":\"Agy Bounded\",\"model\":\"gemini-2.5-pro\"}}\n{{\"type\":\"step_update\",\"text\":\"{filler}\"}}\n"
    );
    fs::write(&agy_path, agy_body).unwrap();
    let agy_meta = AntigravityProvider.extract_header_meta(&agy_path);
    assert_eq!(agy_meta.session_id_hint.as_deref(), Some("agy-5mib-1"));
    assert_eq!(agy_meta.cwd.as_deref(), Some("/srv/agy-app"));
    assert_eq!(agy_meta.title_hint.as_deref(), Some("Agy Bounded"));
    assert_eq!(agy_meta.model.as_deref(), Some("gemini-2.5-pro"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_history_page_clamps_4mib_request_to_512kib_and_skips_300kib_inline_record() {
    let dir = unique_temp_dir("page-clamp-512k-and-300k-skip");

    // 1. Clamping `max_bytes = 4 MiB` on a ~900 KiB transcript -> clamped to 512 KiB with `has_more = true`
    let big_path = dir.join("normal_900k.jsonl");
    let pad = "word ".repeat(180); // ~900 bytes
    let mut body = String::with_capacity(950_000);
    for i in 0..950 {
        body.push_str(&format!(
            "{{\"type\":\"assistant\",\"uuid\":\"m-{i}\",\"message\":{{\"content\":\"msg {i} {pad}\"}}}}\n"
        ));
    }
    fs::write(&big_path, &body).unwrap();

    let page = read_history_page(
        AgentKind::Claude,
        &big_path,
        None,
        Some(4 * 1024 * 1024),
        None,
        None,
    )
    .unwrap();
    assert!(page.has_more, "4 MiB request must clamp to 512 KiB page");
    assert!(
        page.latest_offset - page.oldest_offset <= HARD_HISTORY_MAX_BYTES as u64,
        "returned byte span must not exceed 512 KiB"
    );
    assert!(!page.messages.is_empty());

    // 2. A 300 KiB single line (> 256 KiB MAX_HISTORY_LINE_BYTES, < 512 KiB page) surrounded
    //    by normal messages is skipped cleanly by `iter_complete_lines` without losing neighbors.
    let inline_path = dir.join("inline_300k.jsonl");
    let before =
        "{\"type\":\"user\",\"uuid\":\"u-pre\",\"message\":{\"content\":\"before 300k\"}}\n";
    let mid_prefix = r#"{"type":"assistant","uuid":"a-300k","message":{"content":""#;
    let mid_suffix = "\"}}\n";
    let mut mid_300k = String::with_capacity(300 * 1024 + 64);
    mid_300k.push_str(mid_prefix);
    for _ in 0..(150 * 1024) {
        mid_300k.push_str("z ");
    }
    mid_300k.push_str(mid_suffix);
    assert!(mid_300k.len() > MAX_HISTORY_LINE_BYTES && mid_300k.len() < HARD_HISTORY_MAX_BYTES);
    let after =
        "{\"type\":\"assistant\",\"uuid\":\"a-post\",\"message\":{\"content\":\"after 300k\"}}\n";
    fs::write(&inline_path, format!("{before}{mid_300k}{after}")).unwrap();

    let p_inline = read_history_page(
        AgentKind::Claude,
        &inline_path,
        None,
        Some(DEFAULT_HISTORY_MAX_BYTES),
        None,
        None,
    )
    .unwrap();
    let ids: Vec<&str> = p_inline.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["u-pre", "a-post"]);
    assert_eq!(p_inline.oldest_offset, 0);
    assert!(!p_inline.has_more);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_history_page_backward_paginates_across_multiple_giant_lines_and_partial_tail() {
    let dir = unique_temp_dir("page-multi-giant");
    let path = dir.join("multi_giant.jsonl");

    let line1 = "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"first\"}}\n";
    let line2 = "{\"type\":\"assistant\",\"uuid\":\"a2\",\"message\":{\"content\":\"middle\"}}\n";

    let giant_prefix = r#"{"type":"assistant","uuid":"g","message":{"content":""#;
    let giant_suffix = "\"}}\n";
    let mut giant = String::with_capacity(4_600_128);
    giant.push_str(giant_prefix);
    for _ in 0..2_300_000 {
        giant.push_str("g ");
    }
    giant.push_str(giant_suffix);
    assert!(giant.len() > HARD_HISTORY_MAX_BYTES);

    let partial_tail = r#"{"type":"user","uuid":"partial","message":{"content":"unterminated"#;

    {
        let mut f = File::create(&path).unwrap();
        f.write_all(line1.as_bytes()).unwrap();
        f.write_all(giant.as_bytes()).unwrap();
        f.write_all(line2.as_bytes()).unwrap();
        f.write_all(giant.as_bytes()).unwrap();
        f.write_all(partial_tail.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    let off_after_l1 = line1.len() as u64;
    let off_after_g1 = off_after_l1 + giant.len() as u64;
    let off_after_l2 = off_after_g1 + line2.len() as u64;
    let off_after_g2 = off_after_l2 + giant.len() as u64;

    // Page 1: skips trailing partial line and giant #2 -> [off_after_l2 .. off_after_g2)
    let p1 = read_history_page(
        AgentKind::Claude,
        &path,
        None,
        Some(DEFAULT_HISTORY_MAX_BYTES),
        None,
        None,
    )
    .unwrap();
    assert!(p1.messages.is_empty());
    assert_eq!(p1.oldest_offset, off_after_l2);
    assert_eq!(p1.latest_offset, off_after_g2);
    assert!(p1.has_more);

    // Page 2: reads `line2` cleanly
    let p2 = read_history_page(
        AgentKind::Claude,
        &path,
        Some(p1.oldest_offset),
        Some(DEFAULT_HISTORY_MAX_BYTES),
        None,
        None,
    )
    .unwrap();
    assert_eq!(p2.messages.len(), 1);
    assert_eq!(p2.messages[0].id, "a2");
    assert_eq!(p2.oldest_offset, off_after_g1);
    assert_eq!(p2.latest_offset, off_after_l2);
    assert!(p2.has_more);

    // Page 3: skips giant #1 cleanly
    let p3 = read_history_page(
        AgentKind::Claude,
        &path,
        Some(p2.oldest_offset),
        Some(DEFAULT_HISTORY_MAX_BYTES),
        None,
        None,
    )
    .unwrap();
    assert!(p3.messages.is_empty());
    assert_eq!(p3.oldest_offset, off_after_l1);
    assert_eq!(p3.latest_offset, off_after_g1);
    assert!(p3.has_more);

    // Page 4: reads `line1` and finishes at offset 0
    let p4 = read_history_page(
        AgentKind::Claude,
        &path,
        Some(p3.oldest_offset),
        Some(DEFAULT_HISTORY_MAX_BYTES),
        None,
        None,
    )
    .unwrap();
    assert_eq!(p4.messages.len(), 1);
    assert_eq!(p4.messages[0].id, "u1");
    assert_eq!(p4.oldest_offset, 0);
    assert_eq!(p4.latest_offset, off_after_l1);
    assert!(!p4.has_more);

    let _ = fs::remove_dir_all(&dir);
}
