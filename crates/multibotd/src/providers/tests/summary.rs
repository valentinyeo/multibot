use super::*;

#[test]
fn antigravity_native_wakes_are_background_and_human_requests_rearm() {
    for wake in [
        json!({"type":"SYSTEM_MESSAGE", "content":"<SYSTEM_MESSAGE>Timer wake: check workers</SYSTEM_MESSAGE>"}),
        json!({"type":"USER_INPUT", "content":"<SYSTEM_MESSAGE>Timer wake</SYSTEM_MESSAGE>"}),
        json!({"type":"USER_INPUT", "source":"SYSTEM_TASK", "content":"Worker finished"}),
        json!({"type":"USER_INPUT", "source":"USER_EXPLICIT", "content":"<USER_REQUEST>[Worker done] finished</USER_REQUEST>"}),
    ] {
        for (text, signal, attention) in [
            ("Sub-worker is actively writing...", None, false),
            (
                "[NoTiFy] Please approve.",
                Some(EscalationSignal::Notify),
                true,
            ),
            (
                "Please approve. <!-- multibot:silent -->",
                Some(EscalationSignal::Silent),
                false,
            ),
        ] {
            let payload = format!(
                "{}\n{wake}\n{}\n",
                json!({"type":"USER_INPUT", "source":"USER_EXPLICIT", "content":"Original human request"}),
                json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":text})
            );
            let parsed = AntigravityProvider.parse_slice(payload.as_bytes(), 0);
            assert_eq!(parsed.escalation, signal);
            assert_eq!(
                super::super::summary::turn_attention(
                    AgentKind::Antigravity,
                    false,
                    false,
                    &parsed
                ),
                (TurnOrigin::Background, attention),
                "{wake}"
            );
            assert!(
                !parsed
                    .last_assistant_preview
                    .as_deref()
                    .unwrap()
                    .contains("[NoTiFy]")
            );
            let human = format!(
                "{payload}{}\n{}\n",
                json!({"type":"USER_INPUT", "source":"USER_EXPLICIT", "content":"<USER_REQUEST>Now reply to me</USER_REQUEST><SYSTEM_MESSAGE>metadata</SYSTEM_MESSAGE>"}),
                json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":"Human reply."})
            );
            let parsed = AntigravityProvider.parse_slice(human.as_bytes(), 0);
            assert_eq!(parsed.escalation, None);
            assert_eq!(
                super::super::summary::turn_attention(
                    AgentKind::Antigravity,
                    false,
                    false,
                    &parsed
                ),
                (TurnOrigin::Human, true)
            );
        }
    }
}

#[test]
fn system_message_quoting_a_user_request_tag_stays_background() {
    // A wake row whose `<SYSTEM_MESSAGE>` quotes command output that happens to contain a
    // `<USER_REQUEST>` tag stays background, not a human turn.
    assert_eq!(
        super::super::summary::classify_user_turn(
            "<SYSTEM_MESSAGE>\nCommand output:\nNone USER_INPUT <USER_REQUEST> /poteto-mode\n=== ALL PROD DEPLOYS ===\n</SYSTEM_MESSAGE>"
        ),
        TurnOrigin::Background
    );
    assert_eq!(
        super::super::summary::classify_user_turn(
            "<SYSTEM_MESSAGE>quoted noise</SYSTEM_MESSAGE><USER_REQUEST>real ask</USER_REQUEST>"
        ),
        TurnOrigin::Human
    );
    assert_eq!(
        super::super::summary::classify_user_turn("<SYSTEM_MESSAGE>Timer wake</SYSTEM_MESSAGE>"),
        TurnOrigin::Background
    );
}

#[test]
fn native_wake_origin_and_escalation_survive_summary_tail_recovery() {
    let dir = unique_temp_dir("background-tail");
    let path = dir.join("agy.jsonl");
    let mut payload = format!(
        "{}\n{}\n{}\n",
        json!({"type":"USER_INPUT", "source":"USER_EXPLICIT", "content":"Original request"}),
        json!({"type":"SYSTEM_MESSAGE", "content":"<SYSTEM_MESSAGE>Timer wake</SYSTEM_MESSAGE>"}),
        json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":"[notify] Please approve."})
    );
    let tool = format!(
        "{}\n",
        json!({"type":"GENERIC", "content":"x".repeat(6000)})
    );
    while payload.len() < SUMMARY_TAIL_SCAN_BYTES * 2 {
        payload.push_str(&tool);
    }
    fs::write(&path, payload).unwrap();
    let parsed = super::super::summary::read_tail_slice_for_summary(&AntigravityProvider, &path);
    assert_eq!(parsed.escalation, Some(EscalationSignal::Notify));
    assert_eq!(
        parsed.last_assistant_preview.as_deref(),
        Some("Please approve.")
    );
    assert_eq!(
        super::super::summary::turn_attention(AgentKind::Antigravity, false, false, &parsed),
        (TurnOrigin::Background, true)
    );
    fs::remove_dir_all(dir).unwrap();
}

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
    fs::write(&claude, "{\"type\":\"assistant\",\"uuid\":\"a1\",\"effort\":\"high\",\"message\":{\"model\":\"claude-opus-4-6\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}],\"usage\":{\"input_tokens\":1000,\"cache_read_input_tokens\":40000,\"cache_creation_input_tokens\":1000}}}\n").unwrap();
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
fn summaries_prefer_persisted_model_and_effort_over_stale_transcript() {
    let dir = unique_temp_dir("summary-persisted-options");
    let stale = dir.join("stale.jsonl");
    let same_family = dir.join("same-family.jsonl");
    fs::write(
        &stale,
        "{\"type\":\"assistant\",\"uuid\":\"a1\",\"effort\":\"low\",\"message\":{\"model\":\"claude-fable-5-2\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]}}\n",
    )
    .unwrap();
    fs::write(
        &same_family,
        "{\"type\":\"assistant\",\"uuid\":\"a2\",\"message\":{\"model\":\"claude-opus-4-6\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}]}}\n",
    )
    .unwrap();
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        "stale".into(),
        SessionMetaEntry {
            model: Some("opus".into()),
            effort: Some(EffortLevel::High),
            ..Default::default()
        },
    );
    metadata.sessions.insert(
        "same-family".into(),
        SessionMetaEntry {
            model: Some("opus".into()),
            ..Default::default()
        },
    );
    let active = HashSet::new();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &active,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    let stale = summarize_session(&ClaudeProvider, &stale, 0, &ctx);
    assert_eq!(
        stale.model.as_deref(),
        Some("opus"),
        "a freshly picked model must beat the stale Fable line"
    );
    assert_eq!(
        stale.effort,
        Some(EffortLevel::High),
        "persisted effort wins over the stale turn effort"
    );
    let same = summarize_session(&ClaudeProvider, &same_family, 0, &ctx);
    assert_eq!(
        same.model.as_deref(),
        Some("Opus 4.6"),
        "a same-family alias keeps the reported version label"
    );
    let mut newer = MetadataStore::default();
    newer.sessions.insert(
        "same-family".into(),
        SessionMetaEntry {
            model: Some("claude-opus-5-6".into()),
            ..Default::default()
        },
    );
    let ctx = DiscoveryContext {
        metadata: &newer,
        ..ctx
    };
    let upgraded = summarize_session(&ClaudeProvider, &same_family, 0, &ctx);
    assert_eq!(
        upgraded.model.as_deref(),
        Some("Opus 5.6"),
        "a chat moved to a newer release shows it before its next turn"
    );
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

#[test]
fn completed_verdicts_and_turn_origin_survive_tools_across_providers() {
    let dir = unique_temp_dir("verdict-signals");
    let ids = HashSet::new();
    let metadata = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &ids,
        active_session_pids: &HashMap::new(),
        connected_session_ids: &ids,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        for (prompt, origin) in [
            ("Please finish the fix", TurnOrigin::Human),
            ("[Worker done] worker finished", TurnOrigin::Background),
            (
                " [WORKER ALERT — FAILED] check logs",
                TurnOrigin::Background,
            ),
            ("[ci-done] CI passed", TurnOrigin::Background),
            ("[release-done] published", TurnOrigin::Background),
            ("[tests-done] passed", TurnOrigin::Background),
            ("[verify-done] verified", TurnOrigin::Background),
            ("Work Hypertask Board 15", TurnOrigin::Background),
            (
                "Work the Multibot board: next ticket",
                TurnOrigin::Background,
            ),
            (
                "[Multibot heartbeat] check progress",
                TurnOrigin::Background,
            ),
            (
                "[Multibot proactive] Scheduled check-in",
                TurnOrigin::Background,
            ),
            ("Work the problem out before answering", TurnOrigin::Human),
            ("Explain [Worker done] markers", TurnOrigin::Human),
            (
                "[Message from Design Lead]: Please finish the fix",
                TurnOrigin::CrossSession,
            ),
            (
                "[Message from CLI]: Please finish the fix",
                TurnOrigin::CrossSession,
            ),
        ] {
            for (marker, escalation) in [
                ("", None),
                ("[notify]", Some(EscalationSignal::Notify)),
                ("[silent]", Some(EscalationSignal::Silent)),
            ] {
                let reply_text = format!(
                    "{marker} # **Shipped** [the fix](https://example.com).\nChecks passed."
                );
                let (user, reply, tool) = match agent {
                    AgentKind::Codex => (
                        json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":prompt}]}}),
                        json!({"type":"response_item", "payload":{"type":"message", "role":"assistant", "phase":"final_answer", "content":[{"type":"output_text", "text":reply_text}]}}),
                        json!({"type":"response_item", "payload":{"type":"function_call", "call_id":"tool", "name":"exec_command", "arguments":"{\"command\":\"mkdir -p handoffs && cat > handoffs/result\"}"}}),
                    ),
                    AgentKind::Antigravity => (
                        json!({"type":"USER_INPUT", "source":"USER_EXPLICIT", "content":prompt}),
                        json!({"type":"PLANNER_RESPONSE", "status":"DONE", "content":reply_text}),
                        json!({"type":"PLANNER_RESPONSE", "status":"DONE", "tool_calls":[{"name":"run_command", "args":{"command":"mkdir -p handoffs && cat > handoffs/result"}}]}),
                    ),
                    AgentKind::Pi => (
                        json!({"type":"message", "id":"user", "message":{"role":"user", "content":[{"type":"text", "text":prompt}]}}),
                        json!({"type":"message", "id":"reply", "message":{"role":"assistant", "content":[{"type":"text", "text":reply_text}]}}),
                        json!({"type":"message", "id":"tool", "message":{"role":"assistant", "content":[{"type":"toolCall", "id":"call", "name":"bash", "arguments":{"command":"mkdir -p handoffs && cat > handoffs/result"}}]}}),
                    ),
                    _ => (
                        json!({"type":"user", "uuid":"user", "message":{"content":prompt}}),
                        json!({"type":"assistant", "uuid":"reply", "message":{"stop_reason":"end_turn", "content":[{"type":"text", "text":reply_text}]}}),
                        json!({"type":"assistant", "uuid":"tool", "message":{"stop_reason":"tool_use", "content":[{"type":"tool_use", "id":"call", "name":"bash", "input":{"command":"mkdir -p handoffs && cat > handoffs/result"}}]}}),
                    ),
                };
                let path = dir.join(format!("{agent:?}.jsonl"));
                let completed = format!("{user}\n{reply}\n");
                fs::write(&path, &completed).unwrap();
                let summary = summarize_session_by_agent(agent, &path, now_ms(), &ctx);
                assert_eq!(
                    summary.last_assistant_preview.as_deref(),
                    Some("Shipped the fix."),
                    "{agent:?}"
                );
                assert_eq!(summary.last_turn_origin, origin, "{agent:?}");
                assert_eq!(summary.escalation, escalation, "{agent:?}");
                assert_eq!(
                    summary.needs_attention,
                    escalation == Some(EscalationSignal::Notify)
                        || (origin == TurnOrigin::Human && escalation.is_none()),
                    "{agent:?}"
                );
                fs::write(&path, format!("{completed}{tool}\n")).unwrap();
                // A stale tool is still not a completed reply, even after the working timeout.
                for mtime in [now_ms(), now_ms() - WORKING_STALENESS_MS - 1] {
                    let running = summarize_session_by_agent(agent, &path, mtime, &ctx);
                    assert_eq!(
                        running.last_assistant_preview, summary.last_assistant_preview,
                        "{agent:?}"
                    );
                    assert_eq!(
                        running.last_assistant_id, summary.last_assistant_id,
                        "{agent:?}"
                    );
                    assert_eq!(running.last_turn_origin, origin, "{agent:?}");
                    assert!(!running.needs_attention, "{agent:?}");
                    assert_eq!(running.escalation, escalation, "{agent:?}");
                }
            }
        }
    }
    let empty = dir.join("empty.jsonl");
    fs::write(&empty, "").unwrap();
    let fresh = summarize_session(&ClaudeProvider, &empty, now_ms(), &ctx);
    assert_eq!(fresh.last_assistant_preview.as_deref(), Some("New chat"));
    assert!(fresh.last_assistant_id.is_none());
    assert!(!fresh.needs_attention);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn attention_requires_a_completed_current_reply_or_an_explicit_request() {
    for (text, escalates) in [
        ("Done. No follow-up needed.", false),
        ("See https://example.com/?q=done", false),
        ("See https://example.com/?", false),
        ("Use `echo Ready?` to check.", false),
        ("The marker is `[notify]` in the log.", false),
        ("Done.\n```sh\necho 'Ready?'\n```", false),
        ("Done.\nShould we deploy?", true),
        ("**Should we deploy?**", true),
        ("[question] Please confirm the result.", true),
        ("[decision] Choose before release.", true),
        ("Done.\n[notify] Please check the result.", true),
        ("Done.\nDecision needed before publishing.", true),
        ("Done.\nWaiting on you to approve.", true),
    ] {
        let payload = format!(
            "{}\n{}\n",
            json!({"type":"user", "message":{"content":"[Message from CLI]: Check this"}}),
            json!({"type":"assistant", "uuid":"reply", "message":{"content":text}})
        );
        let parsed = ClaudeProvider.parse_slice(payload.as_bytes(), 0);
        assert_eq!(
            super::super::summary::turn_attention(AgentKind::Claude, false, false, &parsed),
            (TurnOrigin::CrossSession, escalates),
            "{text}"
        );
        assert_eq!(
            super::super::summary::turn_attention(AgentKind::Claude, true, false, &parsed),
            (TurnOrigin::CrossSession, false)
        );
        assert_eq!(
            super::super::summary::turn_attention(AgentKind::Claude, true, true, &parsed),
            (TurnOrigin::CrossSession, true)
        );
        assert_eq!(
            super::super::summary::turn_attention(AgentKind::Shell, false, true, &parsed),
            (TurnOrigin::System, false)
        );
        let next_prompt = format!(
            "{payload}{}\n",
            json!({"type":"user", "message":{"content":"New human prompt"}})
        );
        let newer = ClaudeProvider.parse_slice(next_prompt.as_bytes(), 0);
        assert_eq!(
            super::super::summary::turn_attention(AgentKind::Claude, false, false, &newer),
            (TurnOrigin::Human, false)
        );
    }
    let shells = tmux::parse_tmux_sessions_output("BTOP\t123\tbtop\t/repo\t1\tBTOP");
    assert_eq!(shells[0].last_turn_origin, TurnOrigin::System);
    assert!(!shells[0].needs_attention);
}

#[test]
fn verdict_and_cross_session_origin_survive_more_than_one_tail_of_tools() {
    let dir = unique_temp_dir("verdict-before-tools");
    let path = dir.join("session.jsonl");
    let mut payload = format!(
        "{}\n{}\n",
        json!({"type":"user", "message":{"content":"[Message from CLI]: Run the checks"}}),
        json!({"type":"assistant", "uuid":"verdict", "message":{"content":"The fix is ready."}})
    );
    for i in 0..1000 {
        payload.push_str(&format!("{}\n", json!({"type":"assistant", "uuid":format!("tool-{i}"), "message":{"content":[{"type":"tool_use", "id":format!("call-{i}"), "name":"bash", "input":{"command":"mkdir -p handoffs && cat > handoffs/result"}}]}})));
    }
    assert!(payload.len() > 2 * SUMMARY_TAIL_SCAN_BYTES);
    fs::write(&path, payload).unwrap();
    let parsed = super::super::summary::read_tail_slice_for_summary(&ClaudeProvider, &path);
    assert_eq!(
        parsed.last_assistant_preview.as_deref(),
        Some("The fix is ready.")
    );
    assert_eq!(
        super::super::summary::turn_attention(AgentKind::Claude, false, false, &parsed),
        (TurnOrigin::CrossSession, false)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn verdict_recovery_handles_metadata_only_tails_and_large_prose_records() {
    let dir = unique_temp_dir("verdict-long-tail");
    let path = dir.join("session.jsonl");
    let verdict = "A bounded prose verdict. ".repeat(9000);
    let mut payload = format!(
        "{}\n{}\n",
        json!({"type":"user", "message":{"content":"[Message from CLI]: Check this"}}),
        json!({"type":"assistant", "uuid":"verdict", "message":{"content":verdict}})
    );
    for i in 0..2500 {
        payload.push_str(&format!(
            "{}\n",
            json!({"type":"progress", "data":{"step":i}})
        ));
    }
    fs::write(&path, payload).unwrap();
    let parsed = super::super::summary::read_tail_slice_for_summary(&ClaudeProvider, &path);
    assert_eq!(parsed.last_assistant_id.as_deref(), Some("verdict"));
    assert!(
        parsed
            .last_assistant_preview
            .as_deref()
            .unwrap()
            .starts_with("A bounded prose verdict.")
    );
    assert_eq!(parsed.tail_activity, TailActivity::Idle);
    assert_eq!(
        super::super::summary::turn_attention(AgentKind::Claude, false, false, &parsed),
        (TurnOrigin::CrossSession, false)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reply_noise_drops_code_spans_and_urls_without_a_regex() {
    use super::super::summary::strip_reply_noise;
    assert_eq!(strip_reply_noise("use `echo Ready?` now"), "use  now");
    assert_eq!(strip_reply_noise("see https://example.com/?q=1 ok"), "see  ok");
    assert_eq!(strip_reply_noise("``a`b`` tail"), "b`` tail");
    assert_eq!(strip_reply_noise("should we deploy?"), "should we deploy?");
    assert_eq!(strip_reply_noise("no noise here"), "no noise here");
}

#[test]
fn last_human_input_tracks_real_user_turns_not_automated_noise() {
    let dir = unique_temp_dir("summary-human-input");
    let active = HashSet::new();
    let live = LiveActivity::default();
    let server_workspaces = ServerWorkspaceIndex::default();
    let archive = ArchiveStore::default();
    let empty_meta = MetadataStore::default();
    let ctx = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &active,
        metadata: &empty_meta,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &server_workspaces,
    };

    // One real message, then five automated cross-session turns and a reply.
    let human_iso = "2026-01-02T03:04:05.000Z";
    let automated_iso = "2026-01-02T03:04:09.000Z";
    let human_ms = parse_iso_ms(human_iso).unwrap();
    let path = dir.join("human-input.jsonl");
    let mut payload = format!(
        "{}\n",
        json!({"type":"user","uuid":"u-human","timestamp":human_iso,"message":{"content":"Fix the frequent engine"}})
    );
    for index in 0..5 {
        payload.push_str(&format!(
            "{}\n",
            json!({
                "type":"user",
                "uuid": format!("u-auto-{index}"),
                "timestamp": automated_iso,
                "message": {"content": "[Message from CLI]: run the tests"}
            })
        ));
    }
    payload.push_str(&format!(
        "{}\n",
        json!({"type":"assistant","uuid":"a-1","timestamp":automated_iso,"message":{"content":"Done."}})
    ));
    fs::write(&path, payload).unwrap();

    let summary = summarize_session(&ClaudeProvider, &path, now_ms(), &ctx);
    assert_eq!(summary.last_turn_origin, TurnOrigin::CrossSession);
    assert_eq!(
        summary.last_human_input_ms,
        Some(human_ms),
        "the newest human message must survive five automated turns after it"
    );

    // An automated-only chat has no human input at all, so it never enters `Frequent`.
    let cron = dir.join("automated-only.jsonl");
    let mut payload = String::new();
    for index in 0..5 {
        payload.push_str(&format!(
            "{}\n",
            json!({
                "type":"user",
                "uuid": format!("cron-{index}"),
                "timestamp": automated_iso,
                "message": {"content": format!("[ci-done] worker {index} finished")}
            })
        ));
    }
    fs::write(&cron, payload).unwrap();
    let summary = summarize_session(&ClaudeProvider, &cron, now_ms(), &ctx);
    assert_eq!(summary.last_human_input_ms, None);

    // The daemon's metadata keeps the timestamp once automated turns push it out of the tail.
    let mut meta = MetadataStore::default();
    meta.record_human_input("automated-only", 555_000);
    // An older stamp for the chat with a real transcript must not win.
    meta.record_human_input("human-input", 1);
    let ctx_with_meta = DiscoveryContext {
        active_session_ids: &active,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &active,
        metadata: &meta,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &server_workspaces,
    };
    let summary = summarize_session(&ClaudeProvider, &cron, now_ms(), &ctx_with_meta);
    assert_eq!(summary.last_human_input_ms, Some(555_000));

    // The transcript's newer human turn still wins over an older metadata stamp.
    let summary = summarize_session(&ClaudeProvider, &path, now_ms(), &ctx_with_meta);
    assert_eq!(summary.last_human_input_ms, Some(human_ms));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn native_resume_id_never_offers_an_id_the_cli_does_not_know() {
    let own = "11111111-2222-3333-4444-555555555555";
    let native = "6a127764-6968-4554-a487-4f3ddafe62bf";
    let brain = "/home/u/.gemini/antigravity-cli/brain/6a127764-6968-4554-a487-4f3ddafe62bf/.system_generated/logs/transcript.jsonl";
    let rollout = "/home/u/.codex/sessions/2026/11/26/rollout-2026-11-26.jsonl";
    let transcript = "/home/u/.claude/projects/-srv/chat.jsonl";
    for (agent, id, path, recorded, expected) in [
        (AgentKind::Claude, own, transcript, None, Some(own)),
        (
            AgentKind::Claude,
            own,
            transcript,
            Some(native),
            Some(native),
        ),
        (AgentKind::Codex, own, rollout, None, Some(own)),
        // A Codex file with no readable header is known only by its file name.
        (AgentKind::Codex, "rollout-2026-11-26", rollout, None, None),
        // Multibot minted this id. Codex learns its own on the first turn.
        (
            AgentKind::Codex,
            own,
            "/home/u/.multibot/codex/a.jsonl",
            None,
            None,
        ),
        (
            AgentKind::Codex,
            own,
            "/home/u/.multibot/codex/a.jsonl",
            Some(native),
            Some(native),
        ),
        (AgentKind::Antigravity, own, brain, None, Some(native)),
        (
            AgentKind::Antigravity,
            own,
            "/home/u/.multibot/history/a.jsonl",
            None,
            None,
        ),
        (
            AgentKind::Antigravity,
            own,
            "/home/u/.multibot/history/a.jsonl",
            Some(native),
            Some(native),
        ),
        (AgentKind::Pi, own, transcript, Some(native), None),
        (AgentKind::Cursor, own, transcript, Some(native), None),
        (AgentKind::Shell, own, "", None, None),
    ] {
        assert_eq!(
            super::super::summary::native_resume_id(agent, id, Path::new(path), recorded)
                .as_deref(),
            expected,
            "{agent:?} {id} {path} {recorded:?}"
        );
    }
}
