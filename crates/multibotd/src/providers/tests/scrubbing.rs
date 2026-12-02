use super::*;

#[test]
fn strip_base64_and_clean_tool_value_scrubs_images() {
    let long_b64 = "A".repeat(300);
    let text = format!("prefix data:image/png;base64,{long_b64} suffix");
    assert_eq!(strip_base64_in_str(&text), "prefix [image omitted] suffix");

    let obj = json!({
        "type": "image",
        "data": long_b64,
    });
    assert_eq!(
        clean_tool_value(&obj),
        Value::String("[image omitted]".into())
    );

    let nested = json!({
        "base64": "should_drop",
        "note": format!("raw:{long_b64}"),
    });
    let cleaned = clean_tool_value(&nested);
    assert!(cleaned.get("base64").is_none());
    assert_eq!(cleaned["note"], "raw:[image omitted]");
}

#[test]
fn strip_base64_scrubs_short_data_image_uris_and_long_raw_blobs() {
    // 1x1 transparent PNG (~92 base64 chars — far below 256-char bare threshold)
    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let input = format!("Before {tiny_png} after");
    assert_eq!(strip_base64_in_str(&input), "Before [image omitted] after");

    // Short non-image alphanumeric string must NOT be scrubbed
    let normal = "token_abc1234567890_normal_text";
    assert_eq!(strip_base64_in_str(normal), normal);
}

#[test]
fn strip_base64_in_str_scrubs_short_uppercase_data_image_uris() {
    let short_upper = "prefix DATA:image/png;base64,AAAA1234== suffix";
    assert_eq!(
        strip_base64_in_str(short_upper),
        "prefix [image omitted] suffix"
    );
    let mixed = "![px](DaTa:IMAGE/JPEG;BASE64,iVBORw0KGgo=)";
    assert_eq!(strip_base64_in_str(mixed), "![px]([image omitted])");
}

#[test]
fn strip_base64_preserves_long_http_url_tokens_but_scrubs_images_and_raw_blobs() {
    let token = "aB09+/Z".repeat(50);
    let access_url = format!(
        "https://triage.ancient-glitter-9ac9.workers.dev/cdn-cgi/access/authorized?nonce=abc&state=deadbeef.{token}%3D%3D"
    );
    let urls = format!("{access_url} https://screencast2.com/G3wBm.png");
    assert_eq!(strip_base64_in_str(&urls), urls);

    let raw_b64 = "B".repeat(300);
    let input = format!("{urls} data:image/png;base64,AAAA== {raw_b64}");
    assert_eq!(
        strip_base64_in_str(&input),
        format!("{urls} [image omitted] [image omitted]")
    );

    for scheme in ["http", "https", "HTTP", "HtTpS"] {
        let url = format!("{scheme}://example.com/{token}?state={token}==");
        for (open, close) in [("", ""), ("\"", "\""), ("'", "'"), ("<", ">"), ("(", ")")] {
            let input = format!("{open}{url}{close} {raw_b64}");
            assert_eq!(
                strip_base64_in_str(&input),
                format!("{open}{url}{close} [image omitted]")
            );
        }
    }
}

#[test]
fn strip_base64_scrubs_data_images_even_inside_http_urls() {
    let token = "A".repeat(300);
    let url = format!(
        "https://example.com/?state={token}&image=DaTa:IMAGE/png;BASE64,AAAA==&next={token}"
    );
    assert_eq!(
        strip_base64_in_str(&url),
        format!("https://example.com/?state={token}&image=[image omitted]&next={token}")
    );
}

#[test]
fn streaming_scrubber_preserves_json_escapes_utf8_and_chunk_boundaries() {
    let huge_a = "A".repeat(600 * 1024);
    let raw_b64 = "B".repeat(300);
    let input = format!(
        concat!(
            r#"{{"tiny":"data:image/png;base64,iVBORw0KGgo=","#,
            r#""huge":"prefix data:image/png;base64,{}== suffix","#,
            r#""mixed":"DATA:IMAGE/SVG+XML;BASE64,iVBORw0KGgo_abc-123","#,
            r#""escaped_slash":"data:image\/png;base64,AAA\/BBB==","#,
            r#""unicode_guard":"🚀日本語 \u0041{} done","#,
            r#""escapes":"quote:\" back:\\ both:\\\" {}","#,
            r#""false1":"data:text/plain,hi","#,
            r#""false2":"data:data:image/png;base64,AAA=","#,
            r#""empty_uri":"data:image/png;base64,","#,
            r#""nested":"{{\"img\":\"data:image/png;base64,{}==\",\"ok\":true}}"}}"#
        ),
        huge_a, raw_b64, raw_b64, raw_b64
    );
    let bytes = input.as_bytes();

    for &chunk_size in &[1usize, 2, 3, 7, 13, SCRUB_CHUNK_BYTES] {
        let mut scrubber = StreamingBase64Scrubber::new(MAX_HISTORY_LINE_BYTES - 1);
        for chunk in bytes.chunks(chunk_size) {
            assert!(
                scrubber.feed_chunk(chunk),
                "scrubber overflowed unexpectedly at chunk_size={chunk_size}"
            );
        }
        let out = scrubber.finish().expect("scrubber finish should succeed");
        let parsed: Value = serde_json::from_slice(&out).unwrap_or_else(|e| {
            panic!(
                "invalid JSON at chunk_size={chunk_size}: {e}\noutput={}",
                String::from_utf8_lossy(&out)
            )
        });

        assert_eq!(parsed["tiny"], "[image omitted]");
        assert_eq!(parsed["huge"], "prefix [image omitted] suffix");
        assert_eq!(parsed["mixed"], "[image omitted]");
        assert_eq!(parsed["escaped_slash"], "[image omitted]");
        assert_eq!(parsed["unicode_guard"], "🚀日本語 A[image omitted] done");
        assert_eq!(
            parsed["escapes"],
            "quote:\" back:\\ both:\\\" [image omitted]"
        );
        assert_eq!(parsed["false1"], "data:text/plain,hi");
        assert_eq!(parsed["false2"], "data:[image omitted]");
        assert_eq!(parsed["empty_uri"], "data:image/png;base64,");
        let nested_str = parsed["nested"].as_str().unwrap();
        let nested_val: Value = serde_json::from_str(nested_str)
            .expect("double-encoded Codex arguments JSON must stay valid");
        assert_eq!(nested_val["img"], "[image omitted]");
        assert_eq!(nested_val["ok"], true);
    }

    // Verify non-base64 oversized payload (>256 KiB) aborts early and returns None
    let mut non_b64 = String::from(r#"{"content":""#);
    for _ in 0..(140 * 1024) {
        non_b64.push_str("x ");
    }
    non_b64.push_str("\"}");
    assert!(scrub_line_bytes(non_b64.as_bytes(), MAX_HISTORY_LINE_BYTES - 1).is_none());
}

#[test]
fn codex_claude_and_antigravity_scrubbed_image_urls_do_not_emit_bogus_image_blocks() {
    let dir = unique_temp_dir("provider-b64-image-guards");
    let b64_600k = "J".repeat(600 * 1024);

    // 1. Codex 600 KiB input_image data URI
    let codex_path = dir.join("rollout-2026-11-26-codex-img.jsonl");
    fs::write(
        &codex_path,
        format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{b64_600k}==\"}}]}}}}\n"
        ),
    )
    .unwrap();
    let codex_page =
        read_history_page(AgentKind::Codex, &codex_path, None, None, None, None).unwrap();
    assert_eq!(codex_page.messages.len(), 1);
    assert_eq!(codex_page.messages[0].text, "[image omitted]");
    assert!(
        !codex_page.messages[0]
            .blocks
            .iter()
            .any(|b| matches!(b, MessageBlock::Image { .. })),
        "Codex must not emit bogus MessageBlock::Image for scrubbed data URI: {:?}",
        codex_page.messages[0].blocks
    );

    // 2. Claude 600 KiB source.url data URI
    let claude_path = dir.join("claude_url_img.jsonl");
    fs::write(
        &claude_path,
        format!(
            "{{\"type\":\"assistant\",\"uuid\":\"a-url\",\"message\":{{\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"url\",\"url\":\"DATA:image/png;base64,{b64_600k}==\"}}}}]}}}}\n"
        ),
    )
    .unwrap();
    let claude_page =
        read_history_page(AgentKind::Claude, &claude_path, None, None, None, None).unwrap();
    assert_eq!(claude_page.messages.len(), 1);
    assert_eq!(claude_page.messages[0].text, "[image omitted]");
    assert!(
        !claude_page.messages[0]
            .blocks
            .iter()
            .any(|b| matches!(b, MessageBlock::Image { .. })),
        "Claude must not emit bogus MessageBlock::Image for scrubbed data URI: {:?}",
        claude_page.messages[0].blocks
    );

    // 3. Antigravity multibot_history role=="tool" string detail & output
    let agy_path = dir.join("agy_tool_b64.history.jsonl");
    fs::write(
        &agy_path,
        format!(
            "{{\"type\":\"multibot_history\",\"row\":{{\"id\":\"t1\",\"role\":\"tool\",\"name\":\"screenshot\",\"detail\":\"in data:image/png;base64,{b64_600k}==\",\"output\":\"out data:image/png;base64,{b64_600k}==\",\"status\":\"completed\"}}}}\n"
        ),
    )
    .unwrap();
    let agy_page =
        read_history_page(AgentKind::Antigravity, &agy_path, None, None, None, None).unwrap();
    assert_eq!(agy_page.messages.len(), 1);
    let tool_blk = agy_page.messages[0].blocks.first().unwrap();
    match tool_blk {
        MessageBlock::ToolUse { detail, output, .. } => {
            assert_eq!(detail, "in [image omitted]");
            assert_eq!(output.as_deref(), Some("out [image omitted]"));
        }
        other => panic!("expected ToolUse block, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&dir);
}
