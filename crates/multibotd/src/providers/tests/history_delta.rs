use super::*;

#[test]
fn partial_trailing_line_and_truncation_reset_in_delta() {
    let dir = unique_temp_dir("delta");
    let path = dir.join("stream.jsonl");
    let line1 = r#"{"type":"user","uuid":"u1","message":{"content":"first"}}"#;
    fs::write(&path, format!("{line1}\n")).unwrap();

    let page = read_history_page(AgentKind::Claude, &path, None, None, None, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    let off1 = page.latest_offset;
    let probe1 = page.probe_sha256.clone();

    // Append partial line without '\n'
    let mut f = OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(br#"{"type":"assistant","uuid":"a1","message":{"content":"sec"#)
        .unwrap();
    f.flush().unwrap();

    let d1 = read_history_delta(AgentKind::Claude, &path, off1, Some(&probe1)).unwrap();
    assert!(matches!(d1, DeltaRead::Unchanged { offset, .. } if offset == off1));

    // Complete the line with '\n'
    f.write_all(b"ond\"}}\n").unwrap();
    f.flush().unwrap();

    let d2 = read_history_delta(AgentKind::Claude, &path, off1, Some(&probe1)).unwrap();
    let (off2, probe2) = match d2 {
        DeltaRead::Appended {
            messages,
            latest_offset,
            probe_sha256,
            ..
        } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, "a1");
            assert_eq!(messages[0].text, "second");
            (latest_offset, probe_sha256)
        }
        other => panic!("expected Appended, got {other:?}"),
    };

    // Rewrite file in place with longer content (different bytes at off2 -> probe mismatch)
    fs::write(
        &path,
        format!(
            "{}\n{}\n{}\n",
            r#"{"type":"user","uuid":"r1","message":{"content":"rotated line 1 with different bytes"}}"#,
            r#"{"type":"assistant","uuid":"r2","message":{"content":"rotated line 2 with different bytes"}}"#,
            r#"{"type":"user","uuid":"r3","message":{"content":"rotated line 3"}}"#
        ),
    )
    .unwrap();

    let d3 = read_history_delta(AgentKind::Claude, &path, off2, Some(&probe2)).unwrap();
    assert!(matches!(d3, DeltaRead::ResetRequired { .. }));

    let _ = fs::remove_dir_all(&dir);
}

/// Writes `count` Claude transcripts, oldest first, one per minute going back in time.
#[test]
fn read_history_delta_skips_complete_single_line_over_4mib_and_keeps_incomplete_partial() {
    let dir = unique_temp_dir("delta-giant-4mib");
    let path = dir.join("giant_delta.jsonl");

    let line1 = "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"initial\"}}\n";
    fs::write(&path, line1).unwrap();

    let page = read_history_page(AgentKind::Claude, &path, None, None, None, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    let prev_offset = page.latest_offset;
    let prev_probe = page.probe_sha256.clone();
    assert_eq!(prev_offset, line1.len() as u64);

    // (a) Append an incomplete 4.5 MiB line (NO '\n' yet) -> must stay Unchanged at prev_offset
    let mut giant_body = String::with_capacity(4_500_128);
    giant_body.push_str(r#"{"type":"assistant","uuid":"giant","message":{"content":""#);
    for _ in 0..2_250_000 {
        giant_body.push_str("x ");
    }
    assert!(giant_body.len() > HARD_HISTORY_MAX_BYTES);
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(giant_body.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    let d_incomplete =
        read_history_delta(AgentKind::Claude, &path, prev_offset, Some(&prev_probe)).unwrap();
    assert!(
        matches!(d_incomplete, DeltaRead::Unchanged { offset, .. } if offset == prev_offset),
        "incomplete >4 MiB line without newline must return Unchanged at prev_offset, got {d_incomplete:?}"
    );

    // (b) Complete the 4.5 MiB line with '\n' and append a normal follow-up line
    let giant_suffix = "\"}}\n";
    let followup = "{\"type\":\"assistant\",\"uuid\":\"follow1\",\"message\":{\"content\":\"FOLLOW_UP_AFTER_GIANT\"}}\n";
    let expected_after_giant = prev_offset + (giant_body.len() + giant_suffix.len()) as u64;
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(giant_suffix.as_bytes()).unwrap();
        f.write_all(followup.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    // First delta skips cleanly past the completed >4 MiB line to nl + 1
    let d_skip =
        read_history_delta(AgentKind::Claude, &path, prev_offset, Some(&prev_probe)).unwrap();
    let (skip_offset, skip_probe) = match d_skip {
        DeltaRead::Appended {
            messages,
            latest_offset,
            probe_sha256,
            ..
        } => {
            assert!(messages.is_empty());
            assert_eq!(latest_offset, expected_after_giant);
            (latest_offset, probe_sha256)
        }
        other => panic!("expected Appended skipping oversized line, got {other:?}"),
    };

    // Second delta parses the normal follow-up line cleanly
    let d_follow =
        read_history_delta(AgentKind::Claude, &path, skip_offset, Some(&skip_probe)).unwrap();
    match d_follow {
        DeltaRead::Appended {
            messages,
            latest_offset,
            ..
        } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, "follow1");
            assert_eq!(messages[0].text, "FOLLOW_UP_AFTER_GIANT");
            assert_eq!(latest_offset, expected_after_giant + followup.len() as u64);
        }
        other => panic!("expected Appended with follow-up message, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_history_delta_handles_exact_256kib_boundary_and_interleaved_giant_lines() {
    let dir = unique_temp_dir("delta-256k-exact-interleaved");
    let path = dir.join("exact_interleaved.jsonl");

    // Build exact 262,144-byte (MAX_HISTORY_LINE_BYTES) valid Claude line
    let prefix = r#"{"type":"assistant","uuid":"exact256k","message":{"content":""#;
    let suffix = "\"}}\n";
    let exact_fill_len = MAX_HISTORY_LINE_BYTES - prefix.len() - suffix.len();
    let mut exact_256k = String::with_capacity(MAX_HISTORY_LINE_BYTES);
    exact_256k.push_str(prefix);
    for _ in 0..(exact_fill_len / 2) {
        exact_256k.push_str("a ");
    }
    if exact_fill_len % 2 == 1 {
        exact_256k.push('a');
    }
    exact_256k.push_str(suffix);
    assert_eq!(exact_256k.len(), MAX_HISTORY_LINE_BYTES);

    // Build exact 262,145-byte (MAX_HISTORY_LINE_BYTES + 1) oversized line
    let over_prefix = r#"{"type":"assistant","uuid":"over256k","message":{"content":""#;
    let over_fill_len = (MAX_HISTORY_LINE_BYTES + 1) - over_prefix.len() - suffix.len();
    let mut over_256k = String::with_capacity(MAX_HISTORY_LINE_BYTES + 1);
    over_256k.push_str(over_prefix);
    for _ in 0..(over_fill_len / 2) {
        over_256k.push_str("b ");
    }
    if over_fill_len % 2 == 1 {
        over_256k.push('b');
    }
    over_256k.push_str(suffix);
    assert_eq!(over_256k.len(), MAX_HISTORY_LINE_BYTES + 1);

    // Build ~4.6 MiB giant line as well
    let giant_prefix = r#"{"type":"assistant","uuid":"giant4m","message":{"content":""#;
    let mut giant_4m = String::with_capacity(4_600_128);
    giant_4m.push_str(giant_prefix);
    for _ in 0..2_300_000 {
        giant_4m.push_str("g ");
    }
    giant_4m.push_str(suffix);

    let small_b =
        "{\"type\":\"user\",\"uuid\":\"s-before\",\"message\":{\"content\":\"BEFORE\"}}\n";
    let small_m = "{\"type\":\"assistant\",\"uuid\":\"s-mid\",\"message\":{\"content\":\"MID\"}}\n";
    let small_a =
        "{\"type\":\"assistant\",\"uuid\":\"s-after\",\"message\":{\"content\":\"AFTER\"}}\n";

    {
        let mut f = File::create(&path).unwrap();
        f.write_all(small_b.as_bytes()).unwrap();
        f.write_all(over_256k.as_bytes()).unwrap();
        f.write_all(small_m.as_bytes()).unwrap();
        f.write_all(giant_4m.as_bytes()).unwrap();
        f.write_all(exact_256k.as_bytes()).unwrap();
        f.write_all(small_a.as_bytes()).unwrap();
        f.flush().unwrap();
    }
    let total_size = fs::metadata(&path).unwrap().len();

    let mut offset = 0u64;
    let mut probe: Option<String> = None;
    let mut collected_ids: Vec<String> = Vec::new();
    let mut skipped_chunks = 0usize;

    while offset < total_size {
        let delta = read_history_delta(AgentKind::Claude, &path, offset, probe.as_deref()).unwrap();
        match delta {
            DeltaRead::Appended {
                messages,
                latest_offset,
                probe_sha256,
                ..
            } => {
                assert!(latest_offset > offset);
                if messages.is_empty() {
                    skipped_chunks += 1;
                } else {
                    for m in messages {
                        collected_ids.push(m.id);
                    }
                }
                offset = latest_offset;
                probe = Some(probe_sha256);
            }
            other => panic!("unexpected delta at offset {offset}: {other:?}"),
        }
    }

    assert_eq!(offset, total_size);
    assert_eq!(
        skipped_chunks, 2,
        "both 256 KiB + 1 and 4.6 MiB lines must be skipped"
    );
    assert_eq!(
        collected_ids,
        vec!["s-before", "s-mid", "exact256k", "s-after"]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_history_delta_streams_300kib_and_1_5mib_base64_and_waits_for_newline() {
    let dir = unique_temp_dir("delta-b64");
    let path = dir.join("stream_b64.jsonl");

    let l0 = "{\"type\":\"user\",\"uuid\":\"u0\",\"message\":{\"content\":\"init\"}}\n";
    fs::write(&path, l0).unwrap();
    let page = read_history_page(AgentKind::Claude, &path, None, None, None, None).unwrap();
    let off0 = page.latest_offset;
    let probe0 = page.probe_sha256.clone();

    // 1. Append incomplete 400 KiB data:image/png;base64,... line without '\n' -> Unchanged
    let b64_400k = "E".repeat(400 * 1024);
    let partial = format!(
        "{{\"type\":\"assistant\",\"uuid\":\"a-400k\",\"message\":{{\"content\":\"img data:image/png;base64,{b64_400k}"
    );
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(partial.as_bytes()).unwrap();
        f.flush().unwrap();
    }
    let d_un = read_history_delta(AgentKind::Claude, &path, off0, Some(&probe0)).unwrap();
    assert!(matches!(d_un, DeltaRead::Unchanged { offset, .. } if offset == off0));

    // Complete the 400 KiB line with '\n'
    let suffix = "==\"}}\n";
    let expected_off1 = off0 + (partial.len() + suffix.len()) as u64;
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(suffix.as_bytes()).unwrap();
        f.flush().unwrap();
    }
    let d1 = read_history_delta(AgentKind::Claude, &path, off0, Some(&probe0)).unwrap();
    let (off1, probe1) = match d1 {
        DeltaRead::Appended {
            messages,
            latest_offset,
            probe_sha256,
            ..
        } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, "a-400k");
            assert_eq!(messages[0].text, "img [image omitted]");
            assert_eq!(messages[0].source_byte_range, Some((off0, expected_off1)));
            assert_eq!(latest_offset, expected_off1);
            let mut f = File::open(&path).unwrap();
            assert_eq!(
                probe_sha256,
                compute_probe_sha256(&mut f, expected_off1).unwrap()
            );
            (latest_offset, probe_sha256)
        }
        other => panic!("expected Appended for 400 KiB b64 line, got {other:?}"),
    };

    // 2. Append a complete 1.5 MiB Anthropic structured base64 line + normal follow-up line
    let b64_1_5m = "F".repeat(1_536 * 1024);
    let l2 = format!(
        "{{\"type\":\"user\",\"uuid\":\"u-1_5m\",\"message\":{{\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{b64_1_5m}\"}}}}]}}}}\n"
    );
    let l3 = "{\"type\":\"assistant\",\"uuid\":\"a-tail\",\"message\":{\"content\":\"done\"}}\n";
    let expected_off2 = off1 + l2.len() as u64;
    let expected_off3 = expected_off2 + l3.len() as u64;
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(l2.as_bytes()).unwrap();
        f.write_all(l3.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    let d2 = read_history_delta(AgentKind::Claude, &path, off1, Some(&probe1)).unwrap();
    let (off2, probe2) = match d2 {
        DeltaRead::Appended {
            messages,
            latest_offset,
            probe_sha256,
            tail_activity,
            ..
        } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, "u-1_5m");
            assert_eq!(messages[0].text, "[image omitted]");
            assert_eq!(messages[0].source_byte_range, Some((off1, expected_off2)));
            assert_eq!(tail_activity, TailActivity::Working);
            assert_eq!(latest_offset, expected_off2);
            (latest_offset, probe_sha256)
        }
        other => panic!("expected Appended for 1.5 MiB Anthropic b64 line, got {other:?}"),
    };

    let d3 = read_history_delta(AgentKind::Claude, &path, off2, Some(&probe2)).unwrap();
    match d3 {
        DeltaRead::Appended {
            messages,
            latest_offset,
            tail_activity,
            ..
        } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, "a-tail");
            assert_eq!(messages[0].text, "done");
            assert_eq!(messages[0].source_byte_range, Some((off2, expected_off3)));
            assert_eq!(latest_offset, expected_off3);
            assert_eq!(tail_activity, TailActivity::Idle);
        }
        other => panic!("expected Appended for follow-up line, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&dir);
}
