use super::*;
use crate::providers::SessionMetaEntry;

fn process(pid: u32, ppid: u32, cmdline: &str, cwd: &str) -> ProcInfo {
    ProcInfo {
        pid,
        ppid,
        cmdline: cmdline.into(),
        session_id: None,
        cwd: Some(cwd.into()),
        started_at_ms: Some(i64::from(pid) * 1000),
    }
}

fn parallel_workers(runner: &str) -> Vec<ProcInfo> {
    let mut processes = vec![process(10, 1, "agy --resume native-owner", "/repo")];
    for (root, key, folder) in [(20, "MBRU-116", "w4"), (30, "MBRU-117", "w5")] {
        let cwd = format!("/home/valentin/projects/multibot-wt-{folder}-subworkers");
        processes.push(process(root, 10, "bash", "/repo"));
        processes.push(process(
            root + 1,
            root,
            &format!("python3 /skills/hypertask-work/lease {key} run -- {runner}"),
            &cwd,
        ));
        processes.push(process(root + 2, root + 1, runner, &cwd));
        processes.push(process(
            root + 3,
            root + 2,
            "systemd-inhibit --what=sleep sleep infinity",
            "/helper",
        ));
        processes.push(process(root + 4, root + 3, "sleep infinity", "/helper"));
    }
    processes
}

fn discover(
    snapshot: &[ProcInfo],
    id: &str,
    agent: AgentKind,
    active: HashMap<String, u32>,
    panes: HashMap<String, Vec<u32>>,
) -> SessionSummary {
    let mut sessions = vec![SessionSummary {
        id: id.into(),
        agent,
        ..Default::default()
    }];
    populate_from_snapshot(
        &mut sessions,
        &MetadataStore::default(),
        &active,
        &panes,
        snapshot,
    );
    sessions.remove(0)
}

#[test]
fn worker_discovery_preserves_parent_turn_state() {
    let snapshot = parallel_workers("hax --provider=codex");
    for working in [false, true] {
        let mut sessions = vec![SessionSummary {
            id: "native-owner".into(),
            agent: AgentKind::Antigravity,
            working,
            ..Default::default()
        }];
        populate_from_snapshot(
            &mut sessions,
            &MetadataStore::default(),
            &HashMap::new(),
            &HashMap::new(),
            &snapshot,
        );
        assert_eq!(sessions[0].subworkers.len(), 2);
        assert_eq!(sessions[0].working, working);
    }
}

#[test]
fn postbox_conversation_workers_survive_newer_active_sibling() {
    let native = "de860fa4-e66e-4380-910d-baae1dec5b07";
    let command = format!(
        "/home/valentin/.local/bin/agy --input-format stream-json --output-format stream-json --dangerously-skip-permissions --print= --conversation {native}"
    );
    let mut snapshot = vec![
        process(10, 1, &command, "/repo"),
        process(11, 1, &command, "/repo"),
    ];
    for (pid, key) in [(20, "PORU-30"), (30, "PORU-32"), (40, "PORU-27")] {
        snapshot.push(process(
            pid,
            10,
            &format!("python3 /home/valentin/.local/share/vstack/skills/hypertask-work/lease {key} run -- /home/valentin/.local/bin/plan-pick --run"),
            "/repo",
        ));
        snapshot.push(process(
            pid + 1,
            pid,
            "/home/valentin/.local/bin/plan-pick --run",
            "/repo",
        ));
    }
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        "postbox".into(),
        SessionMetaEntry {
            native_session_id: Some(native.into()),
            ..Default::default()
        },
    );
    let mut sessions = vec![SessionSummary {
        id: "postbox".into(),
        title: "Postbox Rust 2".into(),
        agent: AgentKind::Antigravity,
        ..Default::default()
    }];
    for active in [
        HashMap::new(),
        HashMap::from([("postbox".into(), 11)]),
        HashMap::from([(native.into(), 11)]),
        HashMap::from([("postbox".into(), 11), (native.into(), 10)]),
    ] {
        populate_from_snapshot(
            &mut sessions,
            &metadata,
            &active,
            &HashMap::new(),
            &snapshot,
        );
        assert!(!sessions[0].working);
        assert_eq!(
            sessions[0]
                .subworkers
                .iter()
                .map(|w| (w.pid, w.label.as_str(), w.runtime.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                (20, "PORU-30", Some("plan-pick")),
                (30, "PORU-32", Some("plan-pick")),
                (40, "PORU-27", Some("plan-pick"))
            ]
        );
    }
    let workers = sessions[0].subworkers.clone();
    snapshot.reverse();
    populate_from_snapshot(
        &mut sessions,
        &metadata,
        &HashMap::new(),
        &HashMap::new(),
        &snapshot,
    );
    assert_eq!(sessions[0].subworkers, workers);
    snapshot.retain(|p| p.pid < 20);
    populate_from_snapshot(
        &mut sessions,
        &metadata,
        &HashMap::new(),
        &HashMap::new(),
        &snapshot,
    );
    assert!(sessions[0].subworkers.is_empty());
}

#[test]
fn active_session_and_native_pids_are_both_searched() {
    let snapshot = vec![
        process(10, 1, "hax -p task", "/repo"),
        process(11, 10, "plan-pick --run", "/repo/first"),
        process(20, 1, "hax -p task", "/repo"),
        process(21, 20, "plan-pick --run", "/repo/second"),
    ];
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        "alias".into(),
        SessionMetaEntry {
            native_session_id: Some("native".into()),
            ..Default::default()
        },
    );
    let mut sessions = vec![SessionSummary {
        id: "alias".into(),
        ..Default::default()
    }];
    populate_from_snapshot(
        &mut sessions,
        &metadata,
        &HashMap::from([("alias".into(), 10), ("native".into(), 20)]),
        &HashMap::new(),
        &snapshot,
    );
    assert_eq!(
        sessions[0]
            .subworkers
            .iter()
            .map(|w| w.pid)
            .collect::<Vec<_>>(),
        vec![11, 21]
    );
}

#[test]
fn fresh_claude_session_id_owns_workers() {
    for command in [
        "claude",
        "node /bin/claude.js",
        "node /opt/@anthropic-ai/claude-code/cli.js",
    ] {
        let snapshot = vec![
            process(
                10,
                1,
                &format!("{command} --session-id de860fa4-e66e-4380-910d-baae1dec5b07"),
                "/repo",
            ),
            process(11, 10, "plan-pick --run", "/repo/worker"),
        ];
        let session = discover(
            &snapshot,
            "de860fa4-e66e-4380-910d-baae1dec5b07",
            AgentKind::Claude,
            HashMap::new(),
            HashMap::new(),
        );
        assert_eq!(session.subworkers.len(), 1);
        assert_eq!(session.subworkers[0].pid, 11);
    }
}

#[test]
fn lease_hax_chains_are_two_workers_not_wrappers() {
    let snapshot =
        parallel_workers("/home/valentin/bin/hax --provider=codex --model=gpt-6.1-sol -p task");
    let session = discover(
        &snapshot,
        "native-owner",
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert!(!session.working);
    assert_eq!(
        session.subworkers,
        vec![
            SubworkerInfo {
                pid: 21,
                label: "MBRU-116".into(),
                ticket: Some("MBRU-116".into()),
                cwd: Some("/home/valentin/projects/multibot-wt-w4-subworkers".into()),
                runtime: Some("codex".into()),
                model: Some("gpt-6.1-sol".into()),
                started_at_ms: Some(21000)
            },
            SubworkerInfo {
                pid: 31,
                label: "MBRU-117".into(),
                ticket: Some("MBRU-117".into()),
                cwd: Some("/home/valentin/projects/multibot-wt-w5-subworkers".into()),
                runtime: Some("codex".into()),
                model: Some("gpt-6.1-sol".into()),
                started_at_ms: Some(31000)
            },
        ]
    );
    let mut reversed = snapshot;
    reversed.reverse();
    assert_eq!(
        session.subworkers,
        discover(
            &reversed,
            "native-owner",
            AgentKind::Antigravity,
            HashMap::new(),
            HashMap::new()
        )
        .subworkers
    );
}

#[test]
fn lease_plan_pick_chains_collapse() {
    let snapshot = parallel_workers("/bin/plan-pick --run --model gpt-6.1-sol");
    let session = discover(
        &snapshot,
        "native-owner",
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 2);
    for (worker, key) in session.subworkers.iter().zip(["MBRU-116", "MBRU-117"]) {
        assert_eq!(worker.ticket.as_deref(), Some(key));
        assert_eq!(worker.runtime.as_deref(), Some("plan-pick"));
        assert_eq!(worker.model.as_deref(), Some("gpt-6.1-sol"));
    }
}

#[test]
fn reader_child_is_owner_but_its_workers_are_counted_once() {
    for agent in ["claude", "codex", "agy"] {
        let mut snapshot = vec![
            process(
                10,
                1,
                &format!("python3 /legacy/reader.py --agent-host {agent} sid"),
                "/repo",
            ),
            process(11, 10, &format!("{agent} --resume sid"), "/repo"),
        ];
        assert!(
            discover(
                &snapshot,
                "sid",
                AgentKind::Claude,
                HashMap::new(),
                HashMap::new()
            )
            .subworkers
            .is_empty()
        );
        snapshot.push(process(12, 11, "bash", "/repo"));
        snapshot.push(process(
            13,
            12,
            "hax --provider=codex --model gpt-6.1-sol",
            "/repo/worker",
        ));
        snapshot.push(process(
            14,
            13,
            "node /bin/codex.js resume worker",
            "/repo/worker",
        ));
        let workers = discover(
            &snapshot,
            "sid",
            AgentKind::Claude,
            HashMap::new(),
            HashMap::new(),
        )
        .subworkers;
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].pid, 13);
        assert_eq!(workers[0].label, "worker");
        assert_eq!(workers[0].runtime.as_deref(), Some("codex"));
    }
}

#[test]
fn tmux_shell_skips_hosted_agy_and_shows_its_two_workers() {
    let mut snapshot = parallel_workers("hax --provider=codex --model=gpt-6.1-sol");
    snapshot[0].ppid = 9;
    snapshot.push(process(9, 1, "bash", "/repo"));
    let session = discover(
        &snapshot,
        "term-56d16ef5",
        AgentKind::Shell,
        HashMap::new(),
        HashMap::from([("term-56d16ef5".into(), vec![9])]),
    );
    assert_eq!(session.subworkers.len(), 2);
    assert!(!session.working);
}

#[test]
fn managed_pid_and_native_id_both_resolve_ownership() {
    let snapshot = parallel_workers("hax --provider=codex");
    let managed = discover(
        &snapshot,
        "managed",
        AgentKind::Antigravity,
        HashMap::from([("managed".into(), 10)]),
        HashMap::new(),
    );
    assert_eq!(managed.subworkers.len(), 2);
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        "alias".into(),
        SessionMetaEntry {
            native_session_id: Some("native-owner".into()),
            ..Default::default()
        },
    );
    let mut sessions = vec![SessionSummary {
        id: "alias".into(),
        ..Default::default()
    }];
    populate_from_snapshot(
        &mut sessions,
        &metadata,
        &HashMap::new(),
        &HashMap::new(),
        &snapshot,
    );
    assert_eq!(sessions[0].subworkers, managed.subworkers);
}

#[test]
fn primary_cli_native_child_is_not_a_worker() {
    let mut snapshot = vec![
        process(
            10,
            1,
            "node /opt/@openai/codex/bin/codex.js resume owner",
            "/repo",
        ),
        process(11, 10, "/opt/codex resume owner", "/repo"),
    ];
    assert!(
        discover(
            &snapshot,
            "owner",
            AgentKind::Codex,
            HashMap::new(),
            HashMap::new()
        )
        .subworkers
        .is_empty()
    );
    snapshot.push(process(
        12,
        11,
        "claude --model sonnet -p task",
        "/repo/worker",
    ));
    let session = discover(
        &snapshot,
        "owner",
        AgentKind::Codex,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1);
    assert_eq!(session.subworkers[0].pid, 12);
    assert_eq!(session.subworkers[0].runtime.as_deref(), Some("claude"));
}

#[test]
fn native_script_agents_and_nested_leases_are_discovered() {
    let snapshot = vec![
        process(
            10,
            1,
            "node /opt/@anthropic-ai/claude-code/cli.js --resume owner",
            "/repo",
        ),
        process(
            11,
            10,
            "node /opt/pi-coding-agent/dist/cli.js -p task",
            "/repo/pi-worker",
        ),
        process(
            12,
            11,
            "python3 /skills/hypertask-work/lease MBRU-118 run -- hax",
            "/repo/nested",
        ),
        process(13, 12, "hax --provider=codex", "/repo/nested"),
    ];
    let session = discover(
        &snapshot,
        "owner",
        AgentKind::Claude,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 2);
    assert_eq!(session.subworkers[0].runtime.as_deref(), Some("pi"));
    assert_eq!(session.subworkers[1].ticket.as_deref(), Some("MBRU-118"));
}

#[test]
fn lease_with_only_helper_descendants_still_counts_once() {
    let snapshot = vec![
        process(10, 1, "agy --resume owner", "/repo"),
        process(11, 10, "bash", "/repo"),
        process(
            12,
            11,
            "python3 /skills/hypertask-work/lease MBRU-117 run -- hax --provider=codex --model=gpt-6.1-sol",
            "/repo/worktree",
        ),
        process(
            13,
            12,
            "systemd-inhibit --what=sleep sleep infinity",
            "/helper",
        ),
        process(14, 13, "sleep infinity", "/helper"),
    ];
    let session = discover(
        &snapshot,
        "owner",
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(
        session.subworkers,
        vec![SubworkerInfo {
            pid: 12,
            label: "MBRU-117".into(),
            ticket: Some("MBRU-117".into()),
            cwd: Some("/repo/worktree".into()),
            runtime: Some("codex".into()),
            model: Some("gpt-6.1-sol".into()),
            started_at_ms: Some(12000),
        }]
    );
    assert!(!session.working);
}

#[test]
fn unrelated_processes_and_prompt_mentions_are_not_workers() {
    let snapshot = vec![
        process(10, 1, "agy --resume owner", "/repo"),
        process(11, 10, "bash -c echo hax --model=ignored MBRU-117", "/repo"),
        process(12, 1, "hax --provider=codex", "/unrelated"),
    ];
    let session = discover(
        &snapshot,
        "owner",
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert!(!session.working);
    assert!(session.subworkers.is_empty());
}

#[test]
fn nul_arguments_keep_prompt_flags_out_of_worker_metadata() {
    let snapshot = vec![
        process(10, 1, "claude\0--resume\0owner\0", "/repo"),
        process(
            11,
            10,
            "hax\0--provider=codex\0--model\0gpt-6.1-sol\0-p\0say --model wrong\0",
            "/repo/worker",
        ),
    ];
    let session = discover(
        &snapshot,
        "owner",
        AgentKind::Claude,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1);
    assert_eq!(session.subworkers[0].model.as_deref(), Some("gpt-6.1-sol"));
}

#[test]
fn lowercase_worktree_slug_yields_ticket_and_label() {
    let worktree = "/home/valentin/projects/hypertask/.worktrees/htpr-10559-mytasks-view-actions-hook";
    let snapshot = vec![
        process(10, 1, "agy --conversation native-id", "/repo"),
        systemd_detached(20, "plan-pick --run", worktree, DETACHED_CHAT),
        process(21, 20, "pi -p work", &format!("{worktree}/crates/app")),
    ];
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
    let worker = &session.subworkers[0];
    assert_eq!(worker.ticket.as_deref(), Some("HTPR-10559"));
    assert_eq!(worker.label, "HTPR-10559");
}

#[test]
fn worktree_ticket_rejects_non_ticket_paths() {
    for path in [
        "/home/valentin/projects/utf-8",
        "/usr/local/node-20/bin",
        "/repo/wt-once",
        "/repo/v2-42",
    ] {
        assert_eq!(super::worktree_ticket(path), None, "{path}");
    }
}

#[test]
fn token_ladder_bash_wrapper_supplies_worker_model_and_provider() {
    let script = "{ export PLAN_PICK_AUTHOR_MODEL=deepseek/deepseek-v4.1-flash; pi --provider commandcode --model deepseek-v4.1-flash -p work; } 2>&1";
    let snapshot = vec![
        process(10, 1, "agy --conversation native-id", "/repo"),
        systemd_detached(20, "token-ladder", "/repo/wt", DETACHED_CHAT),
        process(
            21,
            20,
            &format!("timeout --kill-after=30 2700 bash -c \"{script}\""),
            "/repo/wt",
        ),
        process(22, 21, &format!("bash -c \"{script}\""), "/repo/wt"),
        process(23, 22, "pi -p work", "/repo/wt"),
    ];
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
    let worker = &session.subworkers[0];
    assert_eq!(worker.pid, 20);
    assert_eq!(worker.runtime.as_deref(), Some("commandcode"));
    assert_eq!(worker.model.as_deref(), Some("deepseek-v4.1-flash"));
}

#[cfg(target_os = "linux")]
#[test]
fn stat_handles_parentheses_and_clock_ticks() {
    let fields = [
        "S", "42", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0", "0",
        "0", "1250",
    ]
    .join(" ");
    assert_eq!(
        parse_stat(&format!("7 (a ) process) {fields}"), Some(100000), 250),
        Some((42, Some(105000)))
    );
    assert_eq!(parse_stat("bad stat", Some(0), 100), None);
    assert_eq!(
        parse_stat(&format!("7 (process) {fields}"), None, 100),
        Some((42, None))
    );
}

#[test]
fn environ_session_id_parsing() {
    assert_eq!(
        parse_multibot_session_id_from_environ(
            b"FOO_MULTIBOT_SESSION_ID=wrong\0OTHER=x\0MULTIBOT_SESSION_ID=owner\0TAIL=y\0"
        ),
        Some("owner".into())
    );
    for raw in [
        b"FOO_MULTIBOT_SESSION_ID=wrong".to_vec(),
        b"MULTIBOT_SESSION_ID=".to_vec(),
        format!("MULTIBOT_SESSION_ID={}", "x".repeat(129)).into_bytes(),
        b"MULTIBOT_SESSION_ID=bad\nvalue".to_vec(),
        b"MULTIBOT_SESSION_ID=bad\x7fvalue".to_vec(),
        b"MULTIBOT_SESSION_ID=\xff".to_vec(),
    ] {
        assert_eq!(parse_multibot_session_id_from_environ(&raw), None);
    }
    assert_eq!(
        parse_multibot_session_id_from_environ(
            format!("MULTIBOT_SESSION_ID={}", "x".repeat(128)).as_bytes()
        ),
        Some("x".repeat(128))
    );
}

#[test]
fn new_agent_environ_owns_workers_after_daemon_restart() {
    let id = "61d2820a-0000-0000-0000-000000000001";
    for (command, agent) in [
        (
            "agy --input-format stream-json --output-format stream-json --dangerously-skip-permissions --print=",
            AgentKind::Antigravity,
        ),
        ("codex exec", AgentKind::Codex),
    ] {
        let mut snapshot = vec![
            process(10, 1, command, "/repo"),
            process(20, 10, "lease MBRU-180 run -- plan-pick --run", "/repo"),
            process(21, 20, "plan-pick --run", "/repo"),
            process(22, 21, "hax --provider=codex", "/repo"),
        ];
        snapshot[0].session_id = Some(id.into());
        let session = discover(&snapshot, id, agent, HashMap::new(), HashMap::new());
        assert_eq!(session.subworkers.len(), 1);
        assert_eq!(session.subworkers[0].pid, 20);

        snapshot[0].cmdline = "agy --conversation argv-owner".into();
        assert!(
            discover(
                &snapshot,
                id,
                AgentKind::Antigravity,
                HashMap::new(),
                HashMap::new()
            )
            .subworkers
            .is_empty()
        );
        assert_eq!(
            discover(
                &snapshot,
                "argv-owner",
                AgentKind::Antigravity,
                HashMap::new(),
                HashMap::new()
            )
            .subworkers
            .len(),
            1
        );
    }
}

/// Antigravity starts commands in transient systemd scopes, so the worker's only link to
/// its chat is `MULTIBOT_SESSION_ID` in its environment.
fn systemd_detached(pid: u32, cmdline: &str, cwd: &str, session_id: &str) -> ProcInfo {
    let mut info = process(pid, 1, cmdline, cwd);
    info.session_id = Some(session_id.into());
    info
}

const DETACHED_CHAT: &str = "61d2820a-0000-0000-0000-0000000000aa";

#[test]
fn new_antigravity_chat_does_not_count_itself_as_a_worker() {
    for command in [
        "agy --input-format stream-json --output-format stream-json --dangerously-skip-permissions --print=",
        "agy --input-format=stream-json",
        "agy --print=",
        "agy acp --stdio --dangerously-skip-permissions",
    ] {
        let snapshot = vec![systemd_detached(10, command, "/repo", DETACHED_CHAT)];
        for active_pid in [None, Some(10)] {
            let session = discover(
                &snapshot,
                DETACHED_CHAT,
                AgentKind::Antigravity,
                active_pid
                    .map(|pid| HashMap::from([(DETACHED_CHAT.into(), pid)]))
                    .unwrap_or_default(),
                HashMap::new(),
            );
            assert!(!session.working);
            assert!(
                session.subworkers.is_empty(),
                "{command}: {:?}",
                session.subworkers
            );
        }
    }
}

#[test]
fn new_antigravity_chat_counts_only_its_detached_worker() {
    let mut snapshot = vec![
        systemd_detached(
            10,
            "agy --input-format stream-json --output-format stream-json --dangerously-skip-permissions --print=",
            "/repo",
            DETACHED_CHAT,
        ),
        systemd_detached(30, "plan-pick --run", "/repo/worker", DETACHED_CHAT),
        systemd_detached(31, "pi -p work", "/repo/worker", DETACHED_CHAT),
    ];
    snapshot[2].ppid = 30;
    for active_pid in [None, Some(10)] {
        for reverse in [false, true] {
            if reverse {
                snapshot.reverse();
            }
            let session = discover(
                &snapshot,
                DETACHED_CHAT,
                AgentKind::Antigravity,
                active_pid
                    .map(|pid| HashMap::from([(DETACHED_CHAT.into(), pid)]))
                    .unwrap_or_default(),
                HashMap::new(),
            );
            assert!(!session.working);
            assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
            assert_eq!(session.subworkers[0].pid, 30);
            assert_eq!(session.subworkers[0].runtime.as_deref(), Some("pi"));
        }
    }
}

#[test]
fn hosted_antigravity_environ_process_owns_workers_with_an_active_sibling() {
    let snapshot = vec![
        process(10, 1, "agy --conversation native-id", "/repo"),
        systemd_detached(20, "agy --print=", "/repo", DETACHED_CHAT),
        process(21, 20, "plan-pick --run", "/repo/worker"),
    ];
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::from([(DETACHED_CHAT.into(), 10)]),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
    assert_eq!(session.subworkers[0].pid, 21);
}

#[test]
fn hosted_looking_agy_below_the_owner_or_a_launcher_is_a_worker() {
    let mut below_owner = systemd_detached(
        20,
        "agy --input-format stream-json --print=worker",
        "/worker",
        DETACHED_CHAT,
    );
    below_owner.ppid = 10;
    let mut below_launcher = systemd_detached(31, "agy --print=job", "/job", DETACHED_CHAT);
    below_launcher.ppid = 30;
    let snapshot = vec![
        process(10, 1, "agy --conversation native-id", "/repo"),
        below_owner,
        process(21, 20, "sleep 60", "/worker"),
        systemd_detached(30, "plan-pick --run", "/job", DETACHED_CHAT),
        below_launcher,
    ];
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::from([(DETACHED_CHAT.into(), 10)]),
        HashMap::new(),
    );
    assert_eq!(
        session
            .subworkers
            .iter()
            .map(|w| (w.pid, w.runtime.as_deref()))
            .collect::<Vec<_>>(),
        vec![(20, Some("agy")), (30, Some("agy"))]
    );
}

#[test]
fn active_owner_environ_is_not_a_detached_worker() {
    for (command, agent) in [
        ("codex exec", AgentKind::Codex),
        ("claude -p chat", AgentKind::Claude),
        ("pi -p chat", AgentKind::Pi),
    ] {
        let mut snapshot = vec![
            systemd_detached(10, command, "/repo", DETACHED_CHAT),
            systemd_detached(20, "plan-pick --run", "/repo/worker", DETACHED_CHAT),
            systemd_detached(21, "pi -p work", "/repo/worker", DETACHED_CHAT),
        ];
        snapshot[2].ppid = 20;
        let session = discover(
            &snapshot,
            DETACHED_CHAT,
            agent,
            HashMap::from([(DETACHED_CHAT.into(), 10)]),
            HashMap::new(),
        );
        assert_eq!(
            session.subworkers.len(),
            1,
            "{command}: {:?}",
            session.subworkers
        );
        assert_eq!(session.subworkers[0].pid, 20);
    }
}

#[test]
fn active_primary_wrapper_and_descendants_are_not_detached_workers() {
    let mut snapshot = vec![
        systemd_detached(
            10,
            "node /opt/@openai/codex/bin/codex.js exec",
            "/repo",
            DETACHED_CHAT,
        ),
        systemd_detached(11, "/opt/codex exec", "/repo", DETACHED_CHAT),
    ];
    snapshot[1].ppid = 10;
    let active = HashMap::from([(DETACHED_CHAT.into(), 10)]);
    assert!(
        discover(
            &snapshot,
            DETACHED_CHAT,
            AgentKind::Codex,
            active.clone(),
            HashMap::new(),
        )
        .subworkers
        .is_empty()
    );
    let mut launcher = systemd_detached(20, "plan-pick --run", "/repo/worker", DETACHED_CHAT);
    launcher.ppid = 11;
    snapshot.push(launcher);
    let mut pi = systemd_detached(21, "pi -p work", "/repo/worker", DETACHED_CHAT);
    pi.ppid = 20;
    snapshot.push(pi);
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Codex,
        active,
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
    assert_eq!(session.subworkers[0].pid, 20);
    assert_eq!(session.subworkers[0].runtime.as_deref(), Some("pi"));
}

#[test]
fn detached_systemd_run_plan_pick_chain_shows_as_one_worker() {
    let mut snapshot = vec![
        process(10, 1, "agy --conversation native-id", "/repo"),
        systemd_detached(
            30,
            "/home/valentin/.local/bin/plan-pick --run",
            "/home/valentin/projects/multibot-wt-detached",
            DETACHED_CHAT,
        ),
        process(
            31,
            30,
            "bash",
            "/home/valentin/projects/multibot-wt-detached",
        ),
        {
            let mut pi = process(
                32,
                31,
                "pi --provider commandcode --model deepseek/deepseek-v4.1-flash -p work",
                "/home/valentin/projects/multibot-wt-detached",
            );
            pi.session_id = Some(DETACHED_CHAT.into());
            pi
        },
    ];
    snapshot[0].session_id = Some(DETACHED_CHAT.into());
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
    let worker = &session.subworkers[0];
    assert_eq!(worker.pid, 30);
    assert_eq!(worker.runtime.as_deref(), Some("commandcode"));
    assert_eq!(
        worker.model.as_deref(),
        Some("deepseek/deepseek-v4.1-flash")
    );
    assert_eq!(worker.label, "multibot-wt-detached");
    assert!(!session.working);
}

#[test]
fn argv_owner_and_detached_workers_both_show_up() {
    // The chat owns a child chain through argv, and a scope-detached worker through the
    // variable. Neither may hide the other.
    let snapshot = vec![
        process(10, 1, "agy --conversation argv-owner", "/repo"),
        process(11, 10, "plan-pick --run", "/repo/wt-child"),
        process(
            12,
            11,
            "pi --provider commandcode --model deepseek/deepseek-v4.1-flash -p work",
            "/repo/wt-child",
        ),
        systemd_detached(40, "pi -p do the work", "/repo/wt-detached", "argv-owner"),
    ];
    let session = discover(
        &snapshot,
        "argv-owner",
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(
        session
            .subworkers
            .iter()
            .map(|w| (w.pid, w.runtime.as_deref()))
            .collect::<Vec<_>>(),
        vec![(11, Some("commandcode")), (40, Some("pi"))]
    );
}

#[test]
fn standalone_detached_agent_processes_show_as_workers() {
    for command in [
        "claude -p do the work",
        "pi -p do the work",
        "codex exec do the work",
        "hax -p do the work",
        "agy -p do the work",
        "plan-pick --run",
        "token-ladder",
    ] {
        let mut snapshot = vec![
            process(10, 1, "agy --conversation native-id", "/repo"),
            systemd_detached(40, command, "/repo/detached-worker", DETACHED_CHAT),
        ];
        snapshot[0].session_id = Some(DETACHED_CHAT.into());
        let session = discover(
            &snapshot,
            DETACHED_CHAT,
            AgentKind::Antigravity,
            HashMap::from([(DETACHED_CHAT.into(), 10)]),
            HashMap::new(),
        );
        assert_eq!(session.subworkers.len(), 1, "{command}");
        assert_eq!(session.subworkers[0].pid, 40);
        assert_eq!(session.subworkers[0].label, "detached-worker");
    }
}

#[test]
fn detached_worker_that_is_still_a_child_of_the_chat_counts_once() {
    let mut snapshot = vec![
        process(10, 1, "agy --conversation native-id", "/repo"),
        systemd_detached(20, "plan-pick --run", "/repo/wt-once", DETACHED_CHAT),
        process(21, 20, "bash", "/repo/wt-once"),
        systemd_detached(
            22,
            "pi --provider commandcode --model deepseek/deepseek-v4.1-flash -p work",
            "/repo/wt-once",
            DETACHED_CHAT,
        ),
    ];
    snapshot[0].session_id = Some(DETACHED_CHAT.into());
    // The worker is a real child of the chat, and it also carries the variable.
    snapshot[1].ppid = 10;
    snapshot[2].ppid = 20;
    snapshot[3].ppid = 21;
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
    assert_eq!(session.subworkers[0].pid, 20);
    assert_eq!(
        session.subworkers[0].runtime.as_deref(),
        Some("commandcode"),
        "the nested pi must be folded into the plan-pick chain"
    );
}

#[cfg(unix)]
#[test]
fn stop_snapshot_excludes_primary_and_other_sessions_but_includes_worker_descendants() {
    let mut snapshot = parallel_workers("hax --provider=codex");
    snapshot.push(process(70, 1, "agy --conversation other-chat", "/other"));
    snapshot.push(process(71, 70, "hax", "/other"));
    let owned = session_processes_from_snapshot(
        "native-owner",
        AgentKind::Antigravity,
        &MetadataStore::default(),
        &HashMap::from([("native-owner".into(), 10), ("other-chat".into(), 70)]),
        &snapshot,
    );
    assert_eq!(owned.primary_pids, vec![10]);
    assert_eq!(owned.workers.len(), 2);
    let pids: HashSet<_> = owned.worker_pids.into_iter().collect();
    assert_eq!(pids, HashSet::from([21, 22, 23, 24, 31, 32, 33, 34]));
}

#[cfg(unix)]
#[test]
fn stop_snapshot_recovers_orphaned_agy_but_not_its_agy_subworker() {
    let mut worker = process(
        20,
        10,
        "agy --input-format stream-json --print=worker",
        "/worker",
    );
    worker.session_id = Some("orphan".into());
    let snapshot = vec![
        process(10, 1, "agy --conversation orphan", "/chat"),
        worker,
        process(21, 20, "sleep 60", "/worker"),
    ];
    let owned = session_processes_from_snapshot(
        "orphan",
        AgentKind::Antigravity,
        &MetadataStore::default(),
        &HashMap::new(),
        &snapshot,
    );
    assert_eq!(owned.primary_pids, vec![10]);
    assert_eq!(owned.workers.len(), 1);
    assert_eq!(owned.workers[0].pid, 20);
    assert_eq!(
        owned.worker_pids.into_iter().collect::<HashSet<_>>(),
        HashSet::from([20, 21])
    );
}

#[test]
fn ticket_keys_scan_without_a_unicode_regex() {
    for (text, key) in [
        ("MBRU-123", Some("MBRU-123")),
        ("feat(daemon): MBRU-394 do it", Some("MBRU-394")),
        ("lease HTPR-9958 run", Some("HTPR-9958")),
        ("V2-42 fixed", Some("V2-42")),
        ("/home/valentin/projects/mbru-394", None),
        ("plan-pick --run MBRU-7", Some("MBRU-7")),
        ("MBRU-7.", Some("MBRU-7")),
        ("MBRU-12-3", Some("MBRU-12")),
        ("A-MBRU-11", Some("MBRU-11")),
        ("café MBRU-7", Some("MBRU-7")),
        ("FOO_MBRU-1", None),
        ("MBRU-", None),
        ("MBRU-1x", None),
        ("MBRU-1_B", None),
        ("MBRU", None),
        ("-394", None),
        ("", None),
    ] {
        assert_eq!(super::ticket(text).as_deref(), key, "{text}");
    }
}

#[test]
fn detached_shell_wrapper_with_cleared_child_env_attributes_worker() {
    let snapshot = vec![
        process(10, 1, "agy --conversation native-id", "/repo"),
        systemd_detached(
            30,
            "bash -c 'timeout 600 pi -p work'",
            "/repo/wt-wrapper",
            DETACHED_CHAT,
        ),
        process(31, 30, "timeout 600 pi -p work", "/repo/wt-wrapper"),
        process(32, 31, "pi -p work", "/repo/wt-wrapper"),
    ];
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert_eq!(session.subworkers.len(), 1, "{:?}", session.subworkers);
    assert_eq!(session.subworkers[0].pid, 32);
    assert_eq!(session.subworkers[0].runtime.as_deref(), Some("pi"));
    assert_eq!(
        session.subworkers[0].cwd.as_deref(),
        Some("/repo/wt-wrapper")
    );
}

#[test]
fn tagged_shell_wrapper_without_agent_descendants_is_not_a_worker() {
    let snapshot = vec![
        systemd_detached(
            10,
            "agy --input-format stream-json --print=",
            "/repo",
            DETACHED_CHAT,
        ),
        systemd_detached(
            30,
            "bash /home/valentin/.local/share/vstack/tools/gh-wrapper/wait-checks valentinyeo/multibot 1",
            "/repo",
            DETACHED_CHAT,
        ),
        process(31, 30, "sleep 30", "/repo"),
        systemd_detached(
            40,
            "bash -c 'multibotd sessions list'",
            "/repo",
            DETACHED_CHAT,
        ),
    ];
    let session = discover(
        &snapshot,
        DETACHED_CHAT,
        AgentKind::Antigravity,
        HashMap::new(),
        HashMap::new(),
    );
    assert!(session.subworkers.is_empty(), "{:?}", session.subworkers);
}

#[test]
fn detached_opencode_worker_is_recognized() {
    for command in [
        "opencode run work",
        "node /opt/opencode/packages/opencode/src/cli.js run",
    ] {
        let snapshot = vec![
            systemd_detached(
                10,
                "agy --input-format stream-json --print=",
                "/repo",
                DETACHED_CHAT,
            ),
            systemd_detached(40, command, "/repo/detached-worker", DETACHED_CHAT),
        ];
        let session = discover(
            &snapshot,
            DETACHED_CHAT,
            AgentKind::Antigravity,
            HashMap::new(),
            HashMap::new(),
        );
        assert_eq!(session.subworkers.len(), 1, "{command}");
        assert_eq!(session.subworkers[0].pid, 40);
        assert_eq!(session.subworkers[0].runtime.as_deref(), Some("opencode"));
    }
}

#[test]
fn tagged_shell_ancestor_of_primary_chat_is_not_a_subworker() {
    for active in [
        HashMap::new(),
        HashMap::from([(DETACHED_CHAT.into(), 21)]),
    ] {
        let mut snapshot = vec![
            systemd_detached(20, "bash -c 'claude -p chat'", "/repo", DETACHED_CHAT),
            systemd_detached(21, "claude -p chat", "/repo", DETACHED_CHAT),
        ];
        snapshot[1].ppid = 20;
        let session = discover(
            &snapshot,
            DETACHED_CHAT,
            AgentKind::Claude,
            active,
            HashMap::new(),
        );
        assert!(
            session.subworkers.is_empty(),
            "{:?}",
            session.subworkers
        );
    }
}

#[cfg(unix)]
#[test]
fn stop_snapshot_finds_shell_wrapped_worker_and_ignores_chat_ancestor() {
    let mut snapshot = vec![
        systemd_detached(20, "bash -c 'claude -p chat'", "/repo", DETACHED_CHAT),
        systemd_detached(21, "claude -p chat", "/repo", DETACHED_CHAT),
        systemd_detached(
            30,
            "bash -c 'timeout 600 pi -p work'",
            "/repo/wt-wrapper",
            DETACHED_CHAT,
        ),
        process(31, 30, "timeout 600 pi -p work", "/repo/wt-wrapper"),
        process(32, 31, "pi -p work", "/repo/wt-wrapper"),
    ];
    snapshot[1].ppid = 20;
    let owned = session_processes_from_snapshot(
        DETACHED_CHAT,
        AgentKind::Claude,
        &MetadataStore::default(),
        &HashMap::from([(DETACHED_CHAT.into(), 21)]),
        &snapshot,
    );
    assert_eq!(owned.primary_pids, vec![21]);
    assert_eq!(
        owned
            .workers
            .iter()
            .map(|worker| worker.pid)
            .collect::<Vec<_>>(),
        vec![32]
    );
    let pids: HashSet<_> = owned.worker_pids.into_iter().collect();
    assert_eq!(pids, HashSet::from([32]));
}
