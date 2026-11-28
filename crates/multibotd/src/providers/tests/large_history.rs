use super::*;

#[test]
fn read_history_page_scrubs_300kib_520kib_and_2mib_base64_preserving_raw_offsets_and_pairing() {
    let dir = unique_temp_dir("page-b64-scrub");

    // (a) 300 KiB inline data:image/png;base64,... between u-pre and a-post
    {
        let path = dir.join("inline_300k_b64.jsonl");
        let l0 = "{\"type\":\"user\",\"uuid\":\"u-pre\",\"message\":{\"content\":\"before\"}}\n";
        let b64_300k = "A".repeat(300 * 1024);
        let l1 = format!(
            "{{\"type\":\"user\",\"uuid\":\"u-b64\",\"message\":{{\"content\":\"data:image/png;base64,{b64_300k}==\"}}}}\n"
        );
        let l2 =
            "{\"type\":\"assistant\",\"uuid\":\"a-post\",\"message\":{\"content\":\"after\"}}\n";
        let off1 = l0.len() as u64;
        let off2 = off1 + l1.len() as u64;
        let total = off2 + l2.len() as u64;
        fs::write(&path, format!("{l0}{l1}{l2}")).unwrap();

        let page = read_history_page(
            AgentKind::Claude,
            &path,
            None,
            Some(DEFAULT_HISTORY_MAX_BYTES),
            None,
            None,
        )
        .unwrap();
        let ids: Vec<&str> = page.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["u-pre", "u-b64", "a-post"]);
        assert_eq!(page.messages[0].source_byte_range, Some((0, off1)));
        assert_eq!(page.messages[1].source_byte_range, Some((off1, off2)));
        assert_eq!(page.messages[2].source_byte_range, Some((off2, total)));
        assert_eq!(page.messages[1].text, "[image omitted]");
        assert_eq!(page.oldest_offset, 0);
        assert_eq!(page.latest_offset, total);
        assert!(!page.has_more);
        let mut f = File::open(&path).unwrap();
        assert_eq!(
            page.probe_sha256,
            compute_probe_sha256(&mut f, total).unwrap()
        );
    }

    // (b) Exact T2-DMN-06 layout (520 KiB tool_result with 512000 'A's + 20000 'X's + trailing a-b64-2)
    {
        let path = dir.join("t2_dmn_06_shape.jsonl");
        let l0 = "{\"type\":\"user\",\"uuid\":\"u-b64-1\",\"timestamp\":\"2026-11-26T10:00:00Z\",\"message\":{\"role\":\"user\",\"content\":\"Capture screenshot and dump log\"}}\n";
        let l1 = "{\"type\":\"assistant\",\"uuid\":\"a-b64-1\",\"timestamp\":\"2026-11-26T10:00:01Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"tool_use\",\"id\":\"tu_img_1\",\"name\":\"Bash\",\"input\":{\"description\":\"Capture PNG\"}},{\"type\":\"tool_use\",\"id\":\"tu_long_1\",\"name\":\"Bash\",\"input\":{\"description\":\"Dump verbose log\"}}]}}\n";
        let b64_500k = "A".repeat(512_000);
        let long_20k = "X".repeat(20_000);
        let l2 = format!(
            "{{\"type\":\"user\",\"uuid\":\"u-b64-res\",\"timestamp\":\"2026-11-26T10:00:02Z\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"tu_img_1\",\"content\":\"data:image/png;base64,{b64_500k}==\"}},{{\"type\":\"tool_result\",\"tool_use_id\":\"tu_long_1\",\"content\":\"LONG_OUTPUT_LINE_{long_20k}\"}}]}}}}\n"
        );
        let l3 = "{\"type\":\"assistant\",\"uuid\":\"a-b64-2\",\"timestamp\":\"2026-11-26T10:00:03Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Captured and dumped.\"}]}}\n";
        let off1 = l0.len() as u64;
        let off2 = off1 + l1.len() as u64;
        let off3 = off2 + l2.len() as u64;
        let total = off3 + l3.len() as u64;
        assert!(total > HARD_HISTORY_MAX_BYTES as u64);
        fs::write(&path, format!("{l0}{l1}{l2}{l3}")).unwrap();

        let page = read_history_page(
            AgentKind::Claude,
            &path,
            None,
            Some(2 * 1024 * 1024),
            None,
            None,
        )
        .unwrap();
        let ids: Vec<&str> = page.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["u-b64-1", "a-b64-1", "a-b64-2"]);
        assert_eq!(page.messages[0].source_byte_range, Some((0, off1)));
        assert_eq!(page.messages[1].source_byte_range, Some((off1, off2)));
        assert_eq!(page.messages[2].source_byte_range, Some((off3, total)));
        assert_eq!(page.oldest_offset, 0);
        assert_eq!(page.latest_offset, total);
        assert!(!page.has_more);
        let mut f = File::open(&path).unwrap();
        assert_eq!(
            page.probe_sha256,
            compute_probe_sha256(&mut f, total).unwrap()
        );

        let mut saw_omitted = false;
        for blk in &page.messages[1].blocks {
            if let MessageBlock::ToolUse {
                call_id,
                detail,
                output,
                ..
            } = blk
            {
                assert!(detail.chars().count() <= MAX_TOOL_DETAIL_CHARS);
                if let Some(out) = output {
                    assert!(out.chars().count() <= MAX_TOOL_DETAIL_CHARS);
                    assert!(!out.contains(&"A".repeat(256)));
                    if call_id == "tu_img_1" && out.contains("[image omitted]") {
                        saw_omitted = true;
                    }
                }
            }
        }
        assert!(saw_omitted, "paired tu_img_1 must contain [image omitted]");

        // tail=Some(1) must set oldest_offset to exact raw on-disk byte offset of Line 3!
        let tail1 = read_history_page(
            AgentKind::Claude,
            &path,
            None,
            Some(DEFAULT_HISTORY_MAX_BYTES),
            Some(1),
            None,
        )
        .unwrap();
        assert_eq!(tail1.messages.len(), 1);
        assert_eq!(tail1.messages[0].id, "a-b64-2");
        assert_eq!(tail1.oldest_offset, off3);
        assert!(tail1.has_more);
    }

    // (c) 2 MiB Anthropic structured base64 image in direct user/assistant content & EOF
    {
        let path = dir.join("anthropic_2mib.jsonl");
        let l0 = "{\"type\":\"user\",\"uuid\":\"u0\",\"message\":{\"content\":\"start\"}}\n";
        let b64_2m = "B".repeat(2 * 1024 * 1024);
        let l1 = format!(
            "{{\"type\":\"user\",\"uuid\":\"u-img-2m\",\"message\":{{\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{b64_2m}\"}}}}]}}}}\n"
        );
        let l2 = format!(
            "{{\"type\":\"assistant\",\"uuid\":\"a-img-1_5m\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Annotated:\"}},{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{}\"}}}}]}}}}\n",
            "C".repeat(1_500_000)
        );
        let off1 = l0.len() as u64;
        let off2 = off1 + l1.len() as u64;
        let total = off2 + l2.len() as u64;
        fs::write(&path, format!("{l0}{l1}{l2}")).unwrap();

        let page = read_history_page(
            AgentKind::Claude,
            &path,
            None,
            Some(DEFAULT_HISTORY_MAX_BYTES),
            None,
            None,
        )
        .unwrap();
        let ids: Vec<&str> = page.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["u0", "u-img-2m", "a-img-1_5m"]);
        assert_eq!(page.messages[1].text, "[image omitted]");
        assert_eq!(page.messages[1].source_byte_range, Some((off1, off2)));
        assert!(page.messages[2].text.contains("Annotated:"));
        assert!(page.messages[2].text.contains("[image omitted]"));
        assert!(!page.messages[2].text.contains(&"C".repeat(256)));
        assert_eq!(page.messages[2].source_byte_range, Some((off2, total)));
        assert_eq!(page.oldest_offset, 0);
        assert_eq!(page.latest_offset, total);
        assert!(!page.has_more);
        let mut f = File::open(&path).unwrap();
        assert_eq!(
            page.probe_sha256,
            compute_probe_sha256(&mut f, total).unwrap()
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_history_page_paginates_across_1_5mib_base64_surrounded_by_large_prose() {
    let dir = unique_temp_dir("page-prose-b64-prose");
    let path = dir.join("prose_b64_prose.jsonl");

    let pad = "word ".repeat(200); // ~1 KiB per line
    let mut content = String::new();
    let mut expected_ids = Vec::new();
    for i in 0..400 {
        let id = format!("pre-{i}");
        content.push_str(&format!(
            "{{\"type\":\"assistant\",\"uuid\":\"{id}\",\"message\":{{\"content\":\"pre {i} {pad}\"}}}}\n"
        ));
        expected_ids.push(id);
    }

    let b64_start = content.len() as u64;
    let b64_1_5m = "D".repeat(1_536 * 1024);
    let b64_line = format!(
        "{{\"type\":\"user\",\"uuid\":\"mid-b64\",\"message\":{{\"content\":\"Shot data:image/png;base64,{b64_1_5m}==\"}}}}\n"
    );
    content.push_str(&b64_line);
    let b64_end = content.len() as u64;
    expected_ids.push("mid-b64".into());

    for i in 0..300 {
        let id = format!("post-{i}");
        content.push_str(&format!(
            "{{\"type\":\"assistant\",\"uuid\":\"{id}\",\"message\":{{\"content\":\"post {i} {pad}\"}}}}\n"
        ));
        expected_ids.push(id);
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
            Some(DEFAULT_HISTORY_MAX_BYTES),
            None,
            probe.as_deref(),
        )
        .unwrap();
        pages += 1;
        assert!(pages <= 10, "pagination did not terminate");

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

    assert!(pages >= 2, "expected multi-page traversal, got {pages}");
    let got_ids: Vec<String> = collected.iter().map(|m| m.id.clone()).collect();
    assert_eq!(got_ids, expected_ids);
    let mid = collected.iter().find(|m| m.id == "mid-b64").unwrap();
    assert_eq!(mid.text, "Shot [image omitted]");
    assert_eq!(mid.source_byte_range, Some((b64_start, b64_end)));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pathological_20mib_non_base64_spaced_and_unspaced_skip_cleanly_in_page_and_delta() {
    let dir = unique_temp_dir("giant-20mib");
    let l_before =
        "{\"type\":\"user\",\"uuid\":\"u-before\",\"message\":{\"content\":\"before 20m\"}}\n";
    let l_after =
        "{\"type\":\"assistant\",\"uuid\":\"a-after\",\"message\":{\"content\":\"after 20m\"}}\n";

    for (label, chunk_pattern) in [
        ("spaced", "x ".repeat(32 * 1024)),
        ("unspaced", "z".repeat(64 * 1024)),
    ] {
        let path = dir.join(format!("giant_20m_{label}.jsonl"));
        let off_before_giant = l_before.len() as u64;
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(l_before.as_bytes()).unwrap();
            f.write_all(br#"{"type":"assistant","uuid":"g20","message":{"content":""#)
                .unwrap();
            // Write 20 MiB (> MAX_SCRUB_RAW_LINE_BYTES = 16 MiB)
            for _ in 0..320 {
                f.write_all(chunk_pattern.as_bytes()).unwrap();
            }
            f.write_all(b"\"}}\n").unwrap();
            f.write_all(l_after.as_bytes()).unwrap();
            f.flush().unwrap();
        }
        let total_size = fs::metadata(&path).unwrap().len();
        let off_after_giant = total_size - l_after.len() as u64;
        assert!(off_after_giant - off_before_giant > MAX_SCRUB_RAW_LINE_BYTES);

        // Backward pagination via read_history_page
        let p1 = read_history_page(AgentKind::Claude, &path, None, None, None, None).unwrap();
        assert_eq!(p1.messages.len(), 1, "{label} p1 should return a-after");
        assert_eq!(p1.messages[0].id, "a-after");
        assert_eq!(p1.oldest_offset, off_after_giant);
        assert_eq!(p1.latest_offset, total_size);
        assert!(p1.has_more);

        let p2 = read_history_page(
            AgentKind::Claude,
            &path,
            Some(p1.oldest_offset),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(p2.messages.is_empty(), "{label} p2 should skip 20 MiB line");
        assert_eq!(p2.oldest_offset, off_before_giant);
        assert_eq!(p2.latest_offset, off_after_giant);
        assert!(p2.has_more);

        let p3 = read_history_page(
            AgentKind::Claude,
            &path,
            Some(p2.oldest_offset),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(p3.messages.len(), 1, "{label} p3 should return u-before");
        assert_eq!(p3.messages[0].id, "u-before");
        assert_eq!(p3.oldest_offset, 0);
        assert!(!p3.has_more);

        // Forward streaming via read_history_delta
        let mut offset = 0u64;
        let mut probe: Option<String> = None;
        let mut ids = Vec::new();
        let mut skipped = 0usize;
        while offset < total_size {
            match read_history_delta(AgentKind::Claude, &path, offset, probe.as_deref()).unwrap() {
                DeltaRead::Appended {
                    messages,
                    latest_offset,
                    probe_sha256,
                    ..
                } => {
                    assert!(latest_offset > offset);
                    if messages.is_empty() {
                        skipped += 1;
                    } else {
                        ids.extend(messages.into_iter().map(|m| m.id));
                    }
                    offset = latest_offset;
                    probe = Some(probe_sha256);
                }
                other => panic!("{label}: unexpected delta {other:?}"),
            }
        }
        assert_eq!(skipped, 1, "{label}: 20 MiB line must be skipped once");
        assert_eq!(ids, vec!["u-before", "a-after"]);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_history_page_skips_incomplete_trailing_line_over_512kib_and_20mib() {
    let dir = unique_temp_dir("incomplete-trailing-over-512k-20m");

    // Build 5 normal messages m0..m4
    let mut normal_prefix = String::new();
    let mut line_offsets = Vec::new();
    for i in 0..5 {
        line_offsets.push(normal_prefix.len() as u64);
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        normal_prefix.push_str(&format!(
            "{{\"type\":\"{role}\",\"uuid\":\"m{i}\",\"message\":{{\"content\":\"message {i}\"}}}}\n"
        ));
    }
    let off_after_m4 = normal_prefix.len() as u64;

    // Scenario 1: 5 normal messages + 600 KiB incomplete trailing base64 line (no '\n')
    let p_600k = dir.join("incomplete_600k.jsonl");
    let b64_600k = "K".repeat(600 * 1024);
    let partial_600k = format!(
        "{{\"type\":\"user\",\"uuid\":\"u-partial\",\"message\":{{\"content\":\"Shot data:image/png;base64,{b64_600k}"
    );
    fs::write(&p_600k, format!("{normal_prefix}{partial_600k}")).unwrap();

    let expected_probe = {
        let mut f = File::open(&p_600k).unwrap();
        compute_probe_sha256(&mut f, off_after_m4).unwrap()
    };

    // 1a: Default max_bytes = None (512 KiB)
    let page = read_history_page(AgentKind::Claude, &p_600k, None, None, None, None).unwrap();
    let ids: Vec<&str> = page.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["m0", "m1", "m2", "m3", "m4"]);
    assert_eq!(page.oldest_offset, 0);
    assert_eq!(page.latest_offset, off_after_m4);
    assert!(!page.has_more);
    assert_eq!(page.probe_sha256, expected_probe);

    // 1b: Small max_bytes = Some(64) on the same file
    let p_small =
        read_history_page(AgentKind::Claude, &p_600k, None, Some(64), None, None).unwrap();
    let small_ids: Vec<&str> = p_small.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(small_ids, vec!["m4"]);
    assert_eq!(p_small.oldest_offset, line_offsets[4]);
    assert_eq!(p_small.latest_offset, off_after_m4);
    assert!(p_small.has_more);

    // 1c: tail = Some(2) on the same file
    let p_tail = read_history_page(AgentKind::Claude, &p_600k, None, None, Some(2), None).unwrap();
    let tail_ids: Vec<&str> = p_tail.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(tail_ids, vec!["m3", "m4"]);
    assert_eq!(p_tail.oldest_offset, line_offsets[3]);
    assert_eq!(p_tail.latest_offset, off_after_m4);
    assert!(p_tail.has_more);

    // 1d: Follow-up read_history_delta stays Unchanged until '\n' arrives, then emits scrubbed line
    let d_unchanged = read_history_delta(
        AgentKind::Claude,
        &p_600k,
        off_after_m4,
        Some(&expected_probe),
    )
    .unwrap();
    assert!(matches!(
        d_unchanged,
        DeltaRead::Unchanged { offset, .. } if offset == off_after_m4
    ));
    {
        let mut f = OpenOptions::new().append(true).open(&p_600k).unwrap();
        f.write_all(b"\"}}\n").unwrap();
    }
    let d_appended = read_history_delta(
        AgentKind::Claude,
        &p_600k,
        off_after_m4,
        Some(&expected_probe),
    )
    .unwrap();
    match d_appended {
        DeltaRead::Appended { messages, .. } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, "u-partial");
            assert_eq!(messages[0].text, "Shot [image omitted]");
        }
        other => panic!("expected Appended after finishing partial line, got {other:?}"),
    }

    // Scenario 2: 5 normal messages + 20 MiB incomplete trailing line (no '\n', > MAX_RAW_SCAN_BYTES_PER_PAGE)
    let p_20m = dir.join("incomplete_20m.jsonl");
    {
        let mut f = File::create(&p_20m).unwrap();
        f.write_all(normal_prefix.as_bytes()).unwrap();
        let chunk = vec![b'x'; 64 * 1024];
        for _ in 0..320 {
            f.write_all(&chunk).unwrap();
        }
    }
    let page_20m = read_history_page(AgentKind::Claude, &p_20m, None, None, None, None).unwrap();
    let ids_20m: Vec<&str> = page_20m.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids_20m, vec!["m0", "m1", "m2", "m3", "m4"]);
    assert_eq!(page_20m.oldest_offset, 0);
    assert_eq!(page_20m.latest_offset, off_after_m4);
    assert!(!page_20m.has_more);
    assert_eq!(page_20m.probe_sha256, expected_probe);

    // Scenario 3: Single-line file consisting ONLY of a 600 KiB incomplete line (no '\n', line_start == 0)
    let p_only = dir.join("only_incomplete_600k.jsonl");
    fs::write(&p_only, "Y".repeat(600 * 1024)).unwrap();
    let page_only = read_history_page(AgentKind::Claude, &p_only, None, None, None, None).unwrap();
    assert!(page_only.messages.is_empty());
    assert_eq!(page_only.oldest_offset, 0);
    assert_eq!(page_only.latest_offset, 0);
    assert!(!page_only.has_more);
    assert_eq!(page_only.probe_sha256, sha256_hex(&[]));

    // Scenario 4: Mid-line before_offset falling > 512 KiB into a 700 KiB line after m0..m4
    let p_mid = dir.join("mid_before_offset.jsonl");
    let line_700k = format!(
        "{{\"type\":\"user\",\"uuid\":\"u-700k\",\"message\":{{\"content\":\"{}\"}}}}\n",
        "M".repeat(700 * 1024)
    );
    fs::write(&p_mid, format!("{normal_prefix}{line_700k}")).unwrap();
    let page_mid = read_history_page(
        AgentKind::Claude,
        &p_mid,
        Some(off_after_m4 + 600 * 1024),
        None,
        None,
        None,
    )
    .unwrap();
    let ids_mid: Vec<&str> = page_mid.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids_mid, vec!["m0", "m1", "m2", "m3", "m4"]);
    assert_eq!(page_mid.oldest_offset, 0);
    assert_eq!(page_mid.latest_offset, off_after_m4);
    assert!(!page_mid.has_more);

    // Scenario 5: 5 normal + 2 MiB complete base64 + 20 MiB incomplete tail
    let p_combo = dir.join("normal_2m_b64_20m_incomplete.jsonl");
    {
        let mut f = File::create(&p_combo).unwrap();
        f.write_all(normal_prefix.as_bytes()).unwrap();
        let b64_2m = "R".repeat(2 * 1024 * 1024);
        let line_2m = format!(
            "{{\"type\":\"assistant\",\"uuid\":\"a-2m\",\"message\":{{\"content\":\"Done data:image/png;base64,{b64_2m}==\"}}}}\n"
        );
        f.write_all(line_2m.as_bytes()).unwrap();
        let chunk = vec![b'z'; 64 * 1024];
        for _ in 0..320 {
            f.write_all(&chunk).unwrap();
        }
    }
    let c1 = read_history_page(AgentKind::Claude, &p_combo, None, None, None, None).unwrap();
    assert_eq!(c1.messages.len(), 1);
    assert_eq!(c1.messages[0].id, "a-2m");
    assert_eq!(c1.messages[0].text, "Done [image omitted]");
    assert_eq!(c1.oldest_offset, off_after_m4);
    assert!(c1.has_more);

    let c2 = read_history_page(
        AgentKind::Claude,
        &p_combo,
        Some(c1.oldest_offset),
        None,
        None,
        None,
    )
    .unwrap();
    let c2_ids: Vec<&str> = c2.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(c2_ids, vec!["m0", "m1", "m2", "m3", "m4"]);
    assert_eq!(c2.oldest_offset, 0);
    assert!(!c2.has_more);

    let _ = fs::remove_dir_all(&dir);
}
