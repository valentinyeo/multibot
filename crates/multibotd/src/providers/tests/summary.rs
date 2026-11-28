use super::*;

#[test]
fn metadata_only_sessions_are_idle_even_immediately_after_creation() {
    let home = unique_temp_dir("metadata-idle");
    let ids = HashSet::new();
    let metadata = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &ids,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &ids,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    for (agent, header) in [
        (
            AgentKind::Antigravity,
            json!({"type":"multibot_meta", "session_id":"empty"}),
        ),
        (
            AgentKind::Claude,
            json!({"type":"system", "subtype":"init", "session_id":"empty"}),
        ),
        (
            AgentKind::Claude,
            json!({"type":"multibot_meta", "session_id":"empty"}),
        ),
        (
            AgentKind::Codex,
            json!({"type":"session_meta", "payload":{"id":"empty"}}),
        ),
        (
            AgentKind::Pi,
            json!({"type":"session", "version":3, "id":"empty"}),
        ),
        (
            AgentKind::Cursor,
            json!({"type":"multibot_meta", "session_id":"empty"}),
        ),
        (
            AgentKind::Cursor,
            json!({"type":"system", "subtype":"init", "session_id":"empty"}),
        ),
    ] {
        let provider = provider_for(agent);
        let content = format!("{header}\n");
        let parsed = provider.parse_slice(content.as_bytes(), 0);
        assert_eq!(parsed.tail_activity, TailActivity::Idle, "{agent:?}");
        assert!(parsed.messages.is_empty());
        let path = home.join(format!("{agent:?}.jsonl"));
        fs::write(&path, &content).unwrap();
        let mtime = now_ms();
        for age in [0, 10, 4_999] {
            assert!(
                !compute_semantic_working(false, parsed.tail_activity, mtime, mtime + age),
                "{agent:?} at {age}ms"
            );
        }
        assert!(
            !summarize_session(provider.as_ref(), &path, mtime, &ctx).working,
            "{agent:?}"
        );
        match read_history_delta(agent, &path, 0, None).unwrap() {
            DeltaRead::Appended { tail_activity, .. } => {
                assert_eq!(tail_activity, TailActivity::Idle, "{agent:?}");
            }
            other => panic!("expected metadata delta, got {other:?}"),
        }
        let prompt = match agent {
            AgentKind::Codex => {
                json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":"hello"}]}})
            }
            AgentKind::Pi => {
                json!({"type":"message", "id":"u1", "message":{"role":"user", "content":[{"type":"text", "text":"hello"}]}})
            }
            AgentKind::Antigravity => {
                json!({"type":"multibot_history", "row":{"role":"user", "text":"hello"}})
            }
            _ => json!({"type":"user", "message":{"content":"hello"}}),
        };
        let content = format!("{content}{prompt}\n");
        assert_eq!(
            provider.parse_slice(content.as_bytes(), 0).tail_activity,
            TailActivity::Working,
            "{agent:?} after prompt"
        );
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn summaries_report_directory_existence_on_the_server() {
    let home = unique_temp_dir("cwd-exists");
    let ids = HashSet::new();
    let metadata = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &ids,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &ids,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    let cwd = home.join("repo");
    fs::create_dir(&cwd).unwrap();
    let path = home.join("session.jsonl");
    fs::write(
        &path,
        format!(
            "{}\n",
            json!({"type":"session_meta", "payload":{"id":"session", "cwd":cwd}})
        ),
    )
    .unwrap();
    assert_eq!(
        summarize_session(&CodexProvider, &path, now_ms(), &ctx).cwd_exists,
        Some(true)
    );
    fs::remove_dir(&cwd).unwrap();
    assert_eq!(
        summarize_session(&CodexProvider, &path, now_ms(), &ctx).cwd_exists,
        Some(false)
    );
    fs::write(&cwd, "not a directory").unwrap();
    assert_eq!(
        summarize_session(&CodexProvider, &path, now_ms(), &ctx).cwd_exists,
        Some(false)
    );
    fs::write(
        &path,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"session\"}}\n",
    )
    .unwrap();
    assert_eq!(
        summarize_session(&CodexProvider, &path, now_ms(), &ctx).cwd_exists,
        None
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn summaries_forward_reported_effort_and_context() {
    let dir = unique_temp_dir("chat-info-stats");
    let codex = dir.join("codex.jsonl");
    let claude = dir.join("claude.jsonl");
    fs::write(&codex, concat!(
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"stats-codex\",\"cwd\":\"/repo\"}}\n",
        "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5.3-codex\",\"effort\":\"xhigh\"}}\n",
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"model_context_window\":200000,\"last_token_usage\":{\"total_tokens\":42000},\"total_token_usage\":{\"total_tokens\":999999}}}}\n",
    )).unwrap();
    fs::write(&claude, concat!(
        "{\"type\":\"assistant\",\"uuid\":\"a1\",\"effort\":\"high\",\"message\":{\"model\":\"claude-opus-4-6\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}],\"usage\":{\"input_tokens\":1000,\"cache_read_input_tokens\":40000,\"cache_creation_input_tokens\":1000}}}\n",
    )).unwrap();
    let none = HashSet::new();
    let metadata = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &none,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &none,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    let codex = summarize_session(&CodexProvider, &codex, 0, &ctx);
    assert_eq!(codex.model.as_deref(), Some("gpt-5.3-codex"));
    assert_eq!(codex.effort, Some(EffortLevel::Max));
    assert_eq!(codex.context_tokens, Some(42_000));
    assert_eq!(codex.context_limit, Some(200_000));
    let claude = summarize_session(&ClaudeProvider, &claude, 0, &ctx);
    assert_eq!(claude.model.as_deref(), Some("Opus 4.6"));
    assert_eq!(claude.effort, Some(EffortLevel::High));
    assert_eq!(claude.context_tokens, Some(42_000));
    assert_eq!(claude.context_limit, None);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn summaries_preserve_each_agents_working_directory() {
    let home = unique_temp_dir("agent-cwd");
    let metadata = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let ids = HashSet::new();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &ids,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &ids,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    for (agent, record) in [
        (
            AgentKind::Claude,
            json!({"type":"user", "cwd":"/repo/multibot", "message":{"content":"hello"}}),
        ),
        (
            AgentKind::Codex,
            json!({"type":"session_meta", "payload":{"id":"codex-cwd", "cwd":"/repo/multibot"}}),
        ),
        (
            AgentKind::Antigravity,
            json!({"type":"multibot_meta", "session_id":"agy-cwd", "cwd":"/repo/multibot"}),
        ),
        (
            AgentKind::Pi,
            json!({"type":"session", "id":"pi-cwd", "cwd":"/repo/multibot", "version":3}),
        ),
        (
            AgentKind::Cursor,
            json!({"type":"multibot_meta", "session_id":"cursor-cwd", "cwd":"/repo/multibot"}),
        ),
    ] {
        let path = home.join(format!("{agent:?}.jsonl"));
        fs::write(&path, format!("{record}\n")).unwrap();
        assert_eq!(
            summarize_session_by_agent(agent, &path, now_ms(), &ctx)
                .cwd
                .as_deref(),
            Some("/repo/multibot"),
            "{agent:?}"
        );
    }
    let shells = tmux::parse_tmux_sessions_output("shell\t1\tbtop\t/repo/multibot\t0\tbtop");
    assert_eq!(shells[0].cwd.as_deref(), Some("/repo/multibot"));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn semantic_working_rules() {
    let now = 100_000;
    // Hosted PID always overrides to working
    assert!(compute_semantic_working(true, TailActivity::Idle, 0, now));
    // Unanswered user/tool within 30s -> working; older than 30s -> stale false
    assert!(compute_semantic_working(
        false,
        TailActivity::Working,
        now - 5_000,
        now
    ));
    assert!(!compute_semantic_working(
        false,
        TailActivity::Working,
        now - 40_000,
        now
    ));
    // Completed assistant or pending question -> not working
    assert!(!compute_semantic_working(
        false,
        TailActivity::Idle,
        now - 500,
        now
    ));
    assert!(!compute_semantic_working(
        false,
        TailActivity::AwaitingUserInput,
        now - 500,
        now
    ));
}

#[test]
fn summarize_session_handles_400kib_and_2mib_base64_tail_preview_and_working_state() {
    let dir = unique_temp_dir("summary-b64-tail");
    let meta = MetadataStore::default();
    let archive = ArchiveStore::default();
    let active = HashSet::new();
    let live = LiveActivity::default();
    let server_workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &active,
        metadata: &meta,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &server_workspaces,
    };
    let now = now_ms();

    // (a) 400 KiB completed assistant message at mtime=now -> working=false, preview present
    let p_done = dir.join("done_400k.jsonl");
    let b64_400k = "G".repeat(400 * 1024);
    fs::write(
        &p_done,
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{{\"content\":\"take shot\"}}}}\n{{\"type\":\"assistant\",\"uuid\":\"a-400k\",\"message\":{{\"content\":\"Screenshot ready data:image/png;base64,{b64_400k}==\"}}}}\n"
        ),
    )
    .unwrap();
    let s_done = summarize_session(&ClaudeProvider, &p_done, now, &ctx);
    assert!(
        !s_done.working,
        "completed 400 KiB assistant image message must report working=false"
    );
    assert_eq!(s_done.last_assistant_id.as_deref(), Some("a-400k"));
    let preview = s_done.last_assistant_preview.as_deref().unwrap_or("");
    assert!(preview.contains("Screenshot ready"));
    assert!(!preview.contains(&"G".repeat(64)));

    // (b) 2 MiB user Anthropic base64 image at mtime=now-15s -> working=true
    let p_work = dir.join("work_2m.jsonl");
    let b64_2m = "H".repeat(2 * 1024 * 1024);
    fs::write(
        &p_work,
        format!(
            "{{\"type\":\"assistant\",\"uuid\":\"a0\",\"message\":{{\"content\":\"ready\"}}}}\n{{\"type\":\"user\",\"uuid\":\"u-2m\",\"message\":{{\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{b64_2m}\"}}}}]}}}}\n"
        ),
    )
    .unwrap();
    let s_work = summarize_session(&ClaudeProvider, &p_work, now - 15_000, &ctx);
    assert!(
        s_work.working,
        "2 MiB user base64 image message written 15s ago must report working=true"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn summarize_session_handles_2mib_base64_followed_by_trailing_non_message_records() {
    let dir = unique_temp_dir("summary-2m-b64-trailing-non-msg");
    let meta = MetadataStore::default();
    let archive = ArchiveStore::default();
    let active = HashSet::new();
    let live = LiveActivity::default();
    let server_workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &active,
        metadata: &meta,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &server_workspaces,
    };
    let now = now_ms();
    let b64_2m = "T".repeat(2 * 1024 * 1024);

    // (a) Claude 2 MiB completed assistant screenshot (mtime = now - 1s) + file-history-snapshot + progress
    let p_a = dir.join("case_a.jsonl");
    fs::write(
        &p_a,
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{{\"content\":\"send\"}}}}\n\
             {{\"type\":\"assistant\",\"uuid\":\"a-img\",\"message\":{{\"content\":\"Final answer text data:image/png;base64,{b64_2m}==\"}}}}\n\
             {{\"type\":\"file-history-snapshot\",\"snapshot\":{{\"files\":[]}}}}\n\
             {{\"type\":\"progress\",\"data\":{{\"pct\":100}}}}\n"
        ),
    )
    .unwrap();
    let s_a = summarize_session(&ClaudeProvider, &p_a, now - 1_000, &ctx);
    assert!(
        !s_a.working,
        "completed 2 MiB assistant + snapshot must report working=false"
    );
    assert_eq!(s_a.last_assistant_id.as_deref(), Some("a-img"));
    let prev_a = s_a.last_assistant_preview.as_deref().unwrap_or("");
    assert!(prev_a.contains("Final answer text"), "prev_a={prev_a}");
    assert!(!prev_a.contains("TTTT"));

    // (b) Claude 2 MiB user screenshot (mtime = now - 15s) + progress + isSidechain: true
    let p_b = dir.join("case_b.jsonl");
    fs::write(
        &p_b,
        format!(
            "{{\"type\":\"assistant\",\"uuid\":\"a0\",\"message\":{{\"content\":\"ready\"}}}}\n\
             {{\"type\":\"user\",\"uuid\":\"u-img\",\"message\":{{\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{b64_2m}\"}}}}]}}}}\n\
             {{\"type\":\"progress\",\"data\":{{\"step\":1}}}}\n\
             {{\"type\":\"assistant\",\"uuid\":\"a-side\",\"isSidechain\":true,\"message\":{{\"content\":\"side\"}}}}\n"
        ),
    )
    .unwrap();
    let s_b = summarize_session(&ClaudeProvider, &p_b, now - 15_000, &ctx);
    assert!(
        s_b.working,
        "2 MiB user screenshot + progress/isSidechain must report working=true"
    );

    // (c) Claude 2 MiB user screenshot (mtime = now - 15s) + trailing [Request interrupted by user]
    let p_c = dir.join("case_c.jsonl");
    fs::write(
        &p_c,
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u-img\",\"message\":{{\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{b64_2m}\"}}}}]}}}}\n\
             {{\"type\":\"user\",\"uuid\":\"u-int\",\"message\":{{\"content\":\"[Request interrupted by user]\"}}}}\n"
        ),
    )
    .unwrap();
    let s_c = summarize_session(&ClaudeProvider, &p_c, now - 15_000, &ctx);
    assert!(
        !s_c.working,
        "trailing interrupt must override straddling user turn to working=false"
    );

    // (d) Claude 2 MiB assistant screenshot + trailing custom-title
    let p_d = dir.join("case_d.jsonl");
    fs::write(
        &p_d,
        format!(
            "{{\"type\":\"assistant\",\"uuid\":\"a-img\",\"message\":{{\"content\":\"Done answer data:image/png;base64,{b64_2m}==\"}}}}\n\
             {{\"type\":\"custom-title\",\"customTitle\":\"Renamed Session\"}}\n"
        ),
    )
    .unwrap();
    let s_d = summarize_session(&ClaudeProvider, &p_d, now - 1_000, &ctx);
    assert!(!s_d.working);
    assert_eq!(s_d.title, "Renamed Session");
    assert!(
        s_d.last_assistant_preview
            .as_deref()
            .is_some_and(|p| p.contains("Done answer"))
    );

    // (e) Antigravity 2 MiB assistant screenshot + trailing multibot_turn_end
    let p_e = dir.join("case_e.history.jsonl");
    fs::write(
        &p_e,
        format!(
            "{{\"type\":\"multibot_meta\",\"session_id\":\"agy-2m\",\"agent\":\"antigravity\",\"cwd\":\"/repo\",\"title\":\"Agy Shot\"}}\n\
             {{\"type\":\"multibot_history\",\"row\":{{\"id\":\"a-agy\",\"role\":\"assistant\",\"text\":\"Agy done data:image/png;base64,{b64_2m}==\"}}}}\n\
             {{\"type\":\"multibot_turn_end\",\"status\":\"completed\"}}\n"
        ),
    )
    .unwrap();
    let s_e = summarize_session(&AntigravityProvider, &p_e, now - 1_000, &ctx);
    assert!(!s_e.working);
    assert_eq!(s_e.last_assistant_id.as_deref(), Some("a-agy"));
    assert!(
        s_e.last_assistant_preview
            .as_deref()
            .is_some_and(|p| p.contains("Agy done") && !p.contains("TTTT"))
    );

    // (f) Claude 2 MiB earlier screenshot + normal <64 KiB assistant message + file-history-snapshot (fast path)
    let p_f = dir.join("case_f.jsonl");
    fs::write(
        &p_f,
        format!(
            "{{\"type\":\"assistant\",\"uuid\":\"a-old\",\"message\":{{\"content\":\"Old data:image/png;base64,{b64_2m}==\"}}}}\n\
             {{\"type\":\"assistant\",\"uuid\":\"a-new\",\"message\":{{\"content\":\"Fresh short reply\"}}}}\n\
             {{\"type\":\"file-history-snapshot\",\"snapshot\":{{}}}}\n"
        ),
    )
    .unwrap();
    let s_f = summarize_session(&ClaudeProvider, &p_f, now - 1_000, &ctx);
    assert!(!s_f.working);
    assert_eq!(s_f.last_assistant_id.as_deref(), Some("a-new"));
    assert_eq!(
        s_f.last_assistant_preview.as_deref(),
        Some("Fresh short reply")
    );

    // (g) Claude 20 MiB spaced non-base64 + trailing file-history-snapshot (zero extra seeks)
    let p_g = dir.join("case_g.jsonl");
    {
        let mut f = File::create(&p_g).unwrap();
        f.write_all(b"{\"type\":\"assistant\",\"uuid\":\"a-20m\",\"message\":{\"content\":\"")
            .unwrap();
        let chunk = "hello world ".repeat(5461); // ~64 KiB spaced text
        for _ in 0..320 {
            f.write_all(chunk.as_bytes()).unwrap();
        }
        f.write_all(b"\"}}\n{\"type\":\"file-history-snapshot\",\"snapshot\":{}}\n")
            .unwrap();
    }
    let s_g = summarize_session(&ClaudeProvider, &p_g, now - 15_000, &ctx);
    assert!(!s_g.working);

    let _ = fs::remove_dir_all(&dir);
}
