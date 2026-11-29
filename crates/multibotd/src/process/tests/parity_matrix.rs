use super::*;
use multibot_proto::{HandoverContext, HandoverTurn, HarnessChoice, MessageRole};

const AGENTS: [AgentKind; 4] = [
    AgentKind::Antigravity,
    AgentKind::Pi,
    AgentKind::Claude,
    AgentKind::Codex,
];
const AXES: [&str; 7] = [
    "chat_conduct",
    "queuing",
    "model_switching",
    "effort_levels",
    "permissions",
    "attachments_rich_input",
    "lifecycle_isolation",
];
const SWITCHES: [(usize, usize); 16] = [
    (0, 0),
    (0, 1),
    (0, 2),
    (0, 3),
    (1, 0),
    (1, 1),
    (1, 2),
    (1, 3),
    (2, 0),
    (2, 1),
    (2, 2),
    (2, 3),
    (3, 0),
    (3, 1),
    (3, 2),
    (3, 3),
];
const CHAINS: [[usize; 3]; 4] = [[0, 2, 1], [0, 3, 0], [1, 3, 2], [2, 0, 3]];

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        Self(temp_home("parity"))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn parity_registry_has_28_cells_16_switches_and_4_chains() {
    let registry: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../scripts/harness-parity-contract.json"
    ))
    .unwrap();
    let cells = registry["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 28);
    for agent in AGENTS {
        for axis in AXES {
            let name = serde_json::to_value(agent).unwrap();
            let entries: Vec<_> = cells
                .iter()
                .filter(|c| c["agent"] == name && c["axis"] == axis)
                .collect();
            assert_eq!(entries.len(), 1, "{agent:?}/{axis}");
            assert!(!entries[0]["tests"].as_array().unwrap().is_empty());
        }
    }
    let switches = registry["switches"].as_array().unwrap();
    assert_eq!(switches.len(), 16);
    for (a, b) in SWITCHES {
        assert_eq!(
            switches
                .iter()
                .filter(|s| s["from"] == serde_json::to_value(AGENTS[a]).unwrap()
                    && s["to"] == serde_json::to_value(AGENTS[b]).unwrap())
                .count(),
            1
        );
    }
    let chains = registry["chains"].as_array().unwrap();
    assert_eq!(chains.len(), 4);
    for chain in CHAINS {
        let expected: Vec<_> = chain
            .iter()
            .map(|i| serde_json::to_value(AGENTS[*i]).unwrap())
            .collect();
        assert_eq!(
            chains
                .iter()
                .filter(|c| c["agents"] == json!(expected))
                .count(),
            1
        );
    }
}

fn row(agent: AgentKind, role: &str, text: &str, id: &str) -> String {
    let value = match agent {
        AgentKind::Antigravity => {
            json!({"type":"multibot_history", "row":{"id":id,"role":role,"text":text}})
        }
        AgentKind::Pi => json!({"type":"message","id":id,"message":{"role":role,"content":text}}),
        AgentKind::Codex => {
            json!({"type":"event_msg","payload":{"type":if role == "user" {"user_message"} else {"agent_message"},"message":text}})
        }
        AgentKind::Claude => json!({"type":role,"uuid":id,"message":{"content":text}}),
        _ => unreachable!(),
    };
    format!("{value}\n")
}

fn choice(agent: AgentKind, model: &str) -> HarnessChoice {
    HarnessChoice {
        agent,
        model: Some(model.into()),
        label: format!("{agent:?}/{model}"),
    }
}

fn transition(from: AgentKind, to: AgentKind) {
    let home = Scratch::new();
    let source = home.0.join("source.jsonl");
    let original = row(from, "assistant", "MEMORY_42", "old");
    fs::write(&source, &original).unwrap();
    let previous = SessionSummary {
        id: "source".into(),
        agent: from,
        title: "Keep title".into(),
        cwd: Some(home.0.to_string_lossy().into()),
        source_path: source.to_string_lossy().into(),
        workspace: Some("Keep workspace".into()),
        model: Some("m1".into()),
        ..Default::default()
    };
    let context = HandoverContext {
        turns: vec![HandoverTurn {
            role: MessageRole::Assistant,
            text: "MEMORY_42".into(),
        }],
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    let mut busy = previous.clone();
    busy.working = true;
    assert!(
        mgr.switch_harness(busy, choice(to, "m2"), context.clone())
            .is_err()
    );
    mgr.state
        .lock()
        .unwrap()
        .queues
        .entry(previous.id.clone())
        .or_default()
        .push_back(QueuedPrompt {
            message_id: "queued".into(),
            agent: from,
            cwd: previous.cwd.clone(),
            text: "later".into(),
            options: None,
        });
    assert!(
        mgr.switch_harness(previous.clone(), choice(to, "m2"), context.clone())
            .is_err()
    );
    mgr.state.lock().unwrap().queues.clear();
    mgr.switch_harness(previous.clone(), choice(to, "m2"), context.clone())
        .unwrap();
    let ServerEvent::HarnessSwitched {
        previous: old,
        session,
    } = rx.try_recv().unwrap()
    else {
        panic!("missing HarnessSwitched")
    };
    assert_eq!(old, previous);
    assert_eq!(session.title, previous.title);
    assert_eq!(session.cwd, previous.cwd);
    assert_eq!(session.workspace, previous.workspace);
    assert_eq!(session.model.as_deref(), Some("m2"));
    assert_eq!(session.agent, to);
    let saved = crate::continuity::load(&home.0, &session.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.previous_end, original.len() as u64);
    assert_eq!(saved.context, context);
    assert!(!saved.started);
    let wrapped = crate::continuity::prompt(&context, "Visible turn").unwrap();
    fs::write(&session.source_path, row(to, "user", &wrapped, "new")).unwrap();
    let page = crate::continuity::read_page(
        &home.0,
        &session.id,
        to,
        Path::new(&session.source_path),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["MEMORY_42", "Visible turn"]
    );
    assert_eq!(
        page.file_size,
        original.len() as u64 + fs::metadata(&session.source_path).unwrap().len()
    );
    let older = crate::continuity::read_page(
        &home.0,
        &session.id,
        to,
        Path::new(&session.source_path),
        Some(saved.previous_end),
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(older.messages.len(), 1);
    assert_eq!(older.messages[0].text, "MEMORY_42");
    assert!(page.messages[1].source_byte_range.unwrap().0 >= saved.previous_end);
    assert!(ArchiveStore::load(&home.0).is_archived(&previous.id));
    assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
    // Simulate a late upstream write; frozen pagination must not expose it.
    fs::write(
        &source,
        format!(
            "{original}{}",
            row(from, "assistant", "LATE_WRITE_MUST_STAY_HIDDEN", "late")
        ),
    )
    .unwrap();
    let frozen = crate::continuity::read_page(
        &home.0,
        &session.id,
        to,
        Path::new(&session.source_path),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        frozen.messages, page.messages,
        "{from:?} -> {to:?}: previous_end must freeze the old segment"
    );
    assert_eq!(frozen.file_size, page.file_size);
    // A missing target executable must not consume the first-turn context.
    mgr.set_test_bin_override(Some(home.0.join("missing")));
    assert!(
        mgr.dispatch_prompt_internal(
            &session.id,
            to,
            session.cwd.as_deref(),
            "continue",
            false,
            None
        )
        .is_err()
    );
    assert!(
        !crate::continuity::load(&home.0, &session.id)
            .unwrap()
            .unwrap()
            .started
    );
}

macro_rules! switch_test {
    ($name:ident, $from:ident, $to:ident) => {
        #[test]
        fn $name() {
            transition(AgentKind::$from, AgentKind::$to);
        }
    };
}
switch_test!(
    parity_switch_antigravity_antigravity,
    Antigravity,
    Antigravity
);
switch_test!(parity_switch_antigravity_pi, Antigravity, Pi);
switch_test!(parity_switch_antigravity_claude, Antigravity, Claude);
switch_test!(parity_switch_antigravity_codex, Antigravity, Codex);
switch_test!(parity_switch_pi_antigravity, Pi, Antigravity);
switch_test!(parity_switch_pi_pi, Pi, Pi);
switch_test!(parity_switch_pi_claude, Pi, Claude);
switch_test!(parity_switch_pi_codex, Pi, Codex);
switch_test!(parity_switch_claude_antigravity, Claude, Antigravity);
switch_test!(parity_switch_claude_pi, Claude, Pi);
switch_test!(parity_switch_claude_claude, Claude, Claude);
switch_test!(parity_switch_claude_codex, Claude, Codex);
switch_test!(parity_switch_codex_antigravity, Codex, Antigravity);
switch_test!(parity_switch_codex_pi, Codex, Pi);
switch_test!(parity_switch_codex_claude, Codex, Claude);
switch_test!(parity_switch_codex_codex, Codex, Codex);

fn chain(agents: [AgentKind; 3]) {
    let home = Scratch::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    let path = home.0.join("source.jsonl");
    fs::write(&path, row(agents[0], "assistant", "segment-0", "s0")).unwrap();
    let mut session = SessionSummary {
        id: "source".into(),
        agent: agents[0],
        title: "Chain".into(),
        cwd: Some(home.0.to_string_lossy().into()),
        source_path: path.to_string_lossy().into(),
        workspace: Some("Work".into()),
        ..Default::default()
    };
    let mut frozen = Vec::new();
    let mut total = 0;
    for (i, agent) in agents.into_iter().enumerate().skip(1) {
        let bytes = fs::read(&session.source_path).unwrap();
        total += bytes.len() as u64;
        frozen.push((session.source_path.clone(), bytes));
        mgr.switch_harness(
            session.clone(),
            choice(agent, "m2"),
            HandoverContext { turns: Vec::new() },
        )
        .unwrap();
        let ServerEvent::HarnessSwitched { session: next, .. } = rx.try_recv().unwrap() else {
            panic!("missing switch")
        };
        assert_eq!(
            crate::continuity::load(&home.0, &next.id)
                .unwrap()
                .unwrap()
                .previous_end,
            total
        );
        assert_eq!(next.title, "Chain");
        assert_eq!(next.workspace.as_deref(), Some("Work"));
        fs::write(
            &next.source_path,
            row(
                agent,
                "assistant",
                &format!("segment-{i}"),
                &format!("s{i}"),
            ),
        )
        .unwrap();
        session = next;
    }
    let page = crate::continuity::read_page(
        &home.0,
        &session.id,
        session.agent,
        Path::new(&session.source_path),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["segment-0", "segment-1", "segment-2"]
    );
    for (path, bytes) in frozen {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}
#[test]
fn parity_chain_antigravity_claude_pi() {
    chain([AGENTS[0], AGENTS[2], AGENTS[1]]);
}
#[test]
fn parity_chain_antigravity_codex_antigravity() {
    chain([AGENTS[0], AGENTS[3], AGENTS[0]]);
}
#[test]
fn parity_chain_pi_codex_claude() {
    chain([AGENTS[1], AGENTS[3], AGENTS[2]]);
}
#[test]
fn parity_chain_claude_antigravity_codex() {
    chain([AGENTS[2], AGENTS[0], AGENTS[3]]);
}

/// A non-zero CLI exit must reach the user as a visible error for every harness.
///
/// Antigravity is live-stdin driven, so a dying child behaves differently from a one-shot
/// CLI: its next write fails and the daemon reports the closed pipe (MBRU-197).
#[cfg(unix)]
async fn exit_contract(agent: AgentKind, nonzero: bool) {
    use std::os::unix::fs::PermissionsExt;
    let home = Scratch::new();
    let bin = home.0.join("cli");
    fs::write(
        &bin,
        if nonzero {
            "#!/bin/sh\nprintf 'PARITY_EXIT_42' >&2\nexit 42\n"
        } else {
            "#!/bin/sh\nexit 0\n"
        },
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    mgr.send_prompt("exit", agent, Some(home.0.to_str().unwrap()), "hello", None)
        .await
        .unwrap();
    let mut working = Vec::new();
    let mut errors = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx.recv().await {
            match event {
                ServerEvent::Error { message, .. } => errors.push(message),
                ServerEvent::PromptStatus { status, detail, .. } if status == "failed" => {
                    errors.push(detail)
                }
                ServerEvent::HistoryAppend {
                    working: Some(value),
                    ..
                } => {
                    working.push(value);
                    if !value {
                        break;
                    }
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(working, [true, false], "{agent:?}: working transitions");
    if nonzero {
        assert!(
            errors
                .iter()
                .any(|e| e.contains("42") && e.contains("PARITY_EXIT_42")),
            "{agent:?}: CLI exit 42 and stderr must reach the user; observed errors = {errors:?}"
        );
    }
}
macro_rules! exit_tests {
    ($ok:ident, $bug:ident, $agent:ident) => {
        #[cfg(unix)]
        #[tokio::test]
        async fn $ok() {
            exit_contract(AgentKind::$agent, false).await;
        }
    };
}
/// One-shot CLIs already surface a non-zero exit plus its stderr (shipped in MBRU-173).
#[cfg(unix)]
#[tokio::test]
async fn parity_pi_stderr() {
    exit_contract(AgentKind::Pi, true).await;
}
#[cfg(unix)]
#[tokio::test]
async fn parity_claude_stderr() {
    exit_contract(AgentKind::Claude, true).await;
}
#[cfg(unix)]
#[tokio::test]
async fn parity_codex_stderr() {
    exit_contract(AgentKind::Codex, true).await;
}
/// Antigravity is live-stdin driven, so a dead child shows up as a closed pipe.
#[cfg(unix)]
#[tokio::test]
#[ignore = "BUG: cli-nonzero-exit-and-stderr-lost"]
async fn parity_antigravity_stderr() {
    exit_contract(AgentKind::Antigravity, true).await;
}

// Clean-exit contracts: the CLI exits 0 and the chat leaves its working state.
exit_tests!(parity_antigravity_clean_exit, parity_antigravity_stderr, Antigravity);
exit_tests!(parity_pi_clean_exit, parity_pi_stderr, Pi);
exit_tests!(parity_claude_clean_exit, parity_claude_stderr, Claude);
exit_tests!(parity_codex_clean_exit, parity_codex_stderr, Codex);

#[test]
fn parity_model_and_effort_flags() {
    for agent in AGENTS {
        for model in ["m1", "m2"] {
            let options = SessionOptions {
                model: Some(model.into()),
                ..Default::default()
            };
            assert!(validate_options(agent, Some(&options)).is_ok());
            let args = match agent {
                AgentKind::Claude => {
                    build_claude_args("session", "hello", false, Some(&options)).unwrap()
                }
                AgentKind::Codex => {
                    build_codex_args("session", "hello", false, Some(&options)).unwrap()
                }
                AgentKind::Antigravity => build_antigravity_args(None, Some(&options)),
                AgentKind::Pi => continue,
                _ => unreachable!(),
            };
            assert!(args.windows(2).any(|a| a == ["--model", model]));
        }
        for model in ["", "--help", "bad\nmodel"] {
            assert!(
                validate_options(
                    agent,
                    Some(&SessionOptions {
                        model: Some(model.into()),
                        ..Default::default()
                    })
                )
                .is_err()
            );
        }
    }
    for (effort, value) in [
        (EffortLevel::Low, "low"),
        (EffortLevel::Medium, "medium"),
        (EffortLevel::High, "high"),
        (EffortLevel::Max, "xhigh"),
    ] {
        let options = SessionOptions {
            effort: Some(effort),
            ..Default::default()
        };
        for agent in [AgentKind::Antigravity, AgentKind::Codex] {
            assert!(validate_options(agent, Some(&options)).is_ok());
        }
        assert!(
            build_codex_args("session", "hi", false, Some(&options))
                .unwrap()
                .contains(&format!("model_reasoning_effort=\"{value}\""))
        );
        assert!(
            build_antigravity_args(None, Some(&options))
                .contains(&format!("gemini-4-neon-{value}"))
        );
        if effort != EffortLevel::Max {
            assert!(validate_options(AgentKind::Claude, Some(&options)).is_ok());
            assert!(
                build_claude_args("session", "hi", false, Some(&options))
                    .unwrap()
                    .windows(2)
                    .any(|a| a == ["--effort", value])
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "BUG: pi-thinking-override-rejected"]
async fn parity_pi_effort_levels() {
    use std::os::unix::fs::PermissionsExt;
    for (effort, value) in [
        (EffortLevel::Low, "low"),
        (EffortLevel::Medium, "medium"),
        (EffortLevel::High, "high"),
        (EffortLevel::Max, "max"),
    ] {
        let options = SessionOptions {
            effort: Some(effort),
            ..Default::default()
        };
        assert!(
            validate_options(AgentKind::Pi, Some(&options)).is_ok(),
            "Pi --thinking supports effort {effort:?}"
        );
        let home = Scratch::new();
        let log = home.0.join("argv");
        let bin = home.0.join("pi");
        fs::write(
            &bin,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display()),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.0.clone(), tx);
        let _cleanup = ProcessCleanup(Arc::clone(&mgr));
        mgr.set_test_bin_override(Some(bin));
        mgr.send_prompt(
            "effort",
            AgentKind::Pi,
            Some(home.0.to_str().unwrap()),
            "hello",
            Some(options),
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(event) = rx.recv().await {
                if matches!(
                    event,
                    ServerEvent::HistoryAppend {
                        working: Some(false),
                        ..
                    }
                ) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        let args = fs::read_to_string(log).unwrap();
        assert!(
            args.contains(&format!("--thinking\n{value}\n")),
            "Pi effort {effort:?} must reach the CLI as --thinking {value}: {args}"
        );
    }
}

#[test]
fn parity_permission_flags() {
    for (permission, mode, sandbox, approval) in [
        (
            PermissionLevel::FullAccess,
            "",
            "danger-full-access",
            "never",
        ),
        (
            PermissionLevel::Auto,
            "auto",
            "workspace-write",
            "on-request",
        ),
        (
            PermissionLevel::Ask,
            "accept-edits",
            "read-only",
            "on-request",
        ),
    ] {
        let options = SessionOptions {
            permission: Some(permission),
            ..Default::default()
        };
        for agent in AGENTS {
            assert!(validate_options(agent, Some(&options)).is_ok());
        }
        let agy = build_antigravity_args(None, Some(&options));
        if mode.is_empty() {
            assert!(agy.contains(&"--dangerously-skip-permissions".into()));
        } else {
            assert!(agy.windows(2).any(|a| a == ["--mode", mode]));
        }
        for is_new in [true, false] {
            let args = build_codex_args("session", "hi", is_new, Some(&options)).unwrap();
            assert!(args.contains(&format!("sandbox_mode=\"{sandbox}\"")));
            assert!(args.contains(&format!("approval_policy=\"{approval}\"")));
        }
    }
}

/// Pi's permission picker promises a real CLI effect.
///
/// `validate_options` accepts every level for Pi, so the only honest contract is that the
/// choice reaches `argv`. Today `build_pi_cursor_args` never forwards it (MBRU-190), so the
/// composer silently keeps its default permissions.
#[cfg(unix)]
#[tokio::test]
#[ignore = "BUG: pi-permission-flags-not-forwarded"]
async fn parity_pi_permission_flags() {
    permission_reaches_cli(AgentKind::Pi).await;
}

#[cfg(unix)]
#[tokio::test]
async fn parity_claude_permission_flags() {
    permission_reaches_cli(AgentKind::Claude).await;
}

#[cfg(unix)]
#[tokio::test]
async fn parity_codex_permission_flags() {
    permission_reaches_cli(AgentKind::Codex).await;
}

#[cfg(unix)]
#[tokio::test]
async fn parity_antigravity_permission_flags() {
    permission_reaches_cli(AgentKind::Antigravity).await;
}

/// Runs each permission level through a real dispatch and reads the captured `argv`.
///
/// The fake binary stands in for the CLI boundary only; the daemon does all the work.
#[cfg(unix)]
async fn permission_reaches_cli(agent: AgentKind) {
    use std::os::unix::fs::PermissionsExt;
    let home = Scratch::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    let _cleanup = ProcessCleanup(Arc::clone(&mgr));
    let log = home.0.join("argv");
    let bin = home.0.join("cli");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    mgr.set_test_bin_override(Some(bin));
    for permission in [
        PermissionLevel::FullAccess,
        PermissionLevel::Auto,
        PermissionLevel::Ask,
    ] {
        let _ = fs::remove_file(&log);
        let options = SessionOptions {
            permission: Some(permission),
            ..Default::default()
        };
        let _ = mgr
            .send_prompt(
                "perm",
                agent,
                Some(home.0.to_str().unwrap()),
                "hello",
                Some(options),
            )
            .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(event) = rx.recv().await {
                if matches!(
                    event,
                    ServerEvent::HistoryAppend {
                        working: Some(false),
                        ..
                    }
                ) {
                    break;
                }
            }
        })
        .await
        .ok();
        let args = fs::read_to_string(&log).unwrap_or_default();
        let forwarded = match agent {
            AgentKind::Antigravity => match permission {
                PermissionLevel::FullAccess => args.contains("--dangerously-skip-permissions"),
                PermissionLevel::Auto => args.contains("--mode\nauto"),
                PermissionLevel::Ask => args.contains("--mode\naccept-edits"),
            },
            AgentKind::Claude => {
                let expected = match permission {
                    PermissionLevel::FullAccess => "bypassPermissions",
                    PermissionLevel::Auto => "acceptEdits",
                    PermissionLevel::Ask => "default",
                };
                args.lines().any(|line| line == expected)
            }
            AgentKind::Codex => {
                let (sandbox, approval) = match permission {
                    PermissionLevel::FullAccess => ("danger-full-access", "never"),
                    PermissionLevel::Auto => ("workspace-write", "on-request"),
                    PermissionLevel::Ask => ("read-only", "on-request"),
                };
                args.contains(&format!("sandbox_mode=\"{sandbox}\""))
                    && args.contains(&format!("approval_policy=\"{approval}\""))
            }
            // Pi has no `--permission-mode` today; any explicit permission flag counts.
            AgentKind::Pi => ["--permission-mode", "--mode", "--tools", "--sandbox"]
                .iter()
                .any(|flag| args.lines().any(|line| line == *flag)),
            _ => unreachable!(),
        };
        assert!(
            forwarded,
            "{agent:?}/{permission:?}: composer permission never reaches the CLI argv: {args}"
        );
    }
}
#[test]
#[ignore = "BUG: claude-ask-emits-invalid-default-permission-mode"]
fn parity_claude_ask_permission_contract() {
    let options = SessionOptions {
        permission: Some(PermissionLevel::Ask),
        ..Default::default()
    };
    for is_new in [true, false] {
        let args = build_claude_args("session", "hi", is_new, Some(&options)).unwrap();
        let mode = &args[args.iter().position(|a| a == "--permission-mode").unwrap() + 1];
        assert!(
            [
                "acceptEdits",
                "auto",
                "bypassPermissions",
                "manual",
                "dontAsk",
                "plan"
            ]
            .contains(&mode.as_str()),
            "Claude --permission-mode rejected value {mode:?}"
        );
    }
}

#[test]
fn parity_skills_discovery() {
    let home = Scratch::new();
    for folder in [
        ".claude/skills/probe",
        ".agents/skills/probe",
        ".pi/agent/skills/probe",
    ] {
        fs::create_dir_all(home.0.join(folder)).unwrap();
        fs::write(
            home.0.join(folder).join("SKILL.md"),
            "---\nname: parity-probe\ndescription: Contract fixture\n---\nProbe",
        )
        .unwrap();
    }
    for agent in [AgentKind::Antigravity, AgentKind::Claude, AgentKind::Codex] {
        let commands = crate::commands::list_commands(&home.0, agent, Some(&home.0));
        assert!(
            commands.iter().any(|c| c.name == "parity-probe"),
            "{agent:?}: {commands:?}"
        );
    }
}
#[test]
#[ignore = "BUG: pi-skills-discovery-empty"]
fn parity_pi_skills_discovery() {
    let home = Scratch::new();
    let dir = home.0.join(".pi/agent/skills/probe");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: parity-probe\ndescription: Probe\n---\nProbe",
    )
    .unwrap();
    assert!(
        crate::commands::list_commands(&home.0, AgentKind::Pi, Some(&home.0))
            .iter()
            .any(|c| c.name == "parity-probe"),
        "Pi skill parity-probe missing from commands::list_commands"
    );
}

#[tokio::test]
async fn parity_lifecycle_metadata_and_transcript_isolation() {
    for agent in AGENTS {
        let home = Scratch::new();
        let source = home.0.join("source.jsonl");
        let original = row(agent, "assistant", "Keep bytes", "a");
        fs::write(&source, &original).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.0.clone(), tx);
        mgr.rename_session(
            "session".into(),
            agent,
            source.to_string_lossy().into(),
            "New title".into(),
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            ServerEvent::SessionUpdated { .. }
        ));
        assert_eq!(
            MetadataStore::load(&home.0)
                .get("session")
                .unwrap()
                .title
                .as_deref(),
            Some("New title")
        );
        mgr.archive_session(
            "session".into(),
            agent,
            source.to_string_lossy().into(),
            true,
        )
        .await;
        assert!(ArchiveStore::load(&home.0).is_archived("session"));
        mgr.unarchive_session("session".into());
        assert!(!ArchiveStore::load(&home.0).is_archived("session"));
        assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "BUG: switch-leaks-idle-antigravity-host"]
async fn parity_switch_terminates_idle_antigravity_host() {
    let home = Scratch::new();
    let (bin, _) = fake_agy(&home.0);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    let _cleanup = ProcessCleanup(Arc::clone(&mgr));
    mgr.set_test_bin_override(Some(bin));
    mgr.spawn_session(
        AgentKind::Antigravity,
        home.0.to_string_lossy().into(),
        None,
        Some("hello".into()),
        None,
    )
    .await;
    let mut session = None;
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx.recv().await {
            match event {
                ServerEvent::SessionSpawned { session: s } => session = Some(s),
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                } if session.is_some() => break,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let mut session = session.unwrap();
    session.working = false;
    let pid = mgr.active_session_pids()[&session.id];
    mgr.switch_harness(
        session.clone(),
        choice(AgentKind::Claude, "sonnet"),
        HandoverContext { turns: Vec::new() },
    )
    .unwrap();
    let leaked = mgr.connected_session_ids().contains(&session.id);
    let exited = tokio::time::timeout(Duration::from_millis(250), async {
        loop {
            let alive = std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .is_ok();
    // Cleanup cannot depend on the old process still being registered after a switch.
    if !exited {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    mgr.archive_session(session.id.clone(), session.agent, session.source_path, true)
        .await;
    assert!(
        !leaked && exited,
        "old agy PID {pid} survives HarnessSwitched: registered={leaked}, process_exited={exited}"
    );
}

#[cfg(unix)]
async fn captured_dispatch(agent: AgentKind, blank: bool) {
    use std::os::unix::fs::PermissionsExt;
    let home = Scratch::new();
    let log = home.0.join("argv");
    let bin = home.0.join("cli");
    fs::write(&bin, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nif [ \"$1\" = --input-format ]; then IFS= read -r input; printf '%s\\n' \"$input\" >> '{}'; fi\n", log.display(), log.display())).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    let _cleanup = ProcessCleanup(Arc::clone(&mgr));
    mgr.set_test_bin_override(Some(bin));
    let (first_model, second_model) = match agent {
        AgentKind::Antigravity => ("gemini-4-neon", "gemini-4-carbon"),
        AgentKind::Pi => ("openai-codex/gpt-6.1-sol", "openai-codex/gpt-6-sol"),
        AgentKind::Claude => ("sonnet", "opus"),
        AgentKind::Codex => ("gpt-6.1-sol", "gpt-5.4"),
        _ => unreachable!(),
    };
    let mut options = SessionOptions {
        model: Some(first_model.into()),
        effort: (agent != AgentKind::Pi).then_some(EffortLevel::Low),
        ..Default::default()
    };
    mgr.spawn_session(
        agent,
        home.0.to_string_lossy().into(),
        Some("Title".into()),
        if blank { None } else { Some("FIRST_42".into()) },
        Some(options.clone()),
    )
    .await;
    let session = loop {
        match rx.recv().await.unwrap() {
            ServerEvent::SessionSpawned { session } => break session,
            ServerEvent::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    };
    if blank {
        mgr.send_prompt(
            &session.id,
            agent,
            session.cwd.as_deref(),
            "FIRST_42",
            Some(options.clone()),
        )
        .await
        .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx.recv().await {
            if matches!(
                event,
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let args = fs::read_to_string(&log).unwrap();
    assert!(
        args.contains("FIRST_42"),
        "{agent:?}: prompt absent: {args}"
    );
    assert!(
        args.contains(first_model),
        "{agent:?}: initial model flag missing: {args}"
    );
    if agent == AgentKind::Claude {
        assert!(
            args.lines().any(|a| a == "--session-id"),
            "blank Claude turn 1 must create, not resume a nonexistent session: {args}"
        );
    }
    if agent == AgentKind::Codex {
        assert!(
            !args.lines().any(|a| a == "resume"),
            "blank Codex turn 1 must create, not resume a nonexistent session: {args}"
        );
    }
    options.model = Some(second_model.into());
    options.effort = (agent != AgentKind::Pi).then_some(EffortLevel::High);
    mgr.send_prompt(
        &session.id,
        agent,
        session.cwd.as_deref(),
        "SECOND_43",
        Some(options),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx.recv().await {
            if matches!(
                event,
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let args = fs::read_to_string(log).unwrap();
    assert!(args.contains("SECOND_43"));
    assert!(
        args.contains(second_model),
        "{agent:?}: mid-session model flag missing: {args}"
    );
    match agent {
        AgentKind::Antigravity => assert!(args.contains("gemini-4-carbon-high")),
        AgentKind::Claude => assert!(args.contains("--effort\nhigh\n")),
        AgentKind::Codex => assert!(args.contains("model_reasoning_effort=\"high\"")),
        _ => {}
    }
    match agent {
        AgentKind::Claude => assert!(args.lines().any(|a| a == "--resume")),
        AgentKind::Codex => assert!(args.lines().any(|a| a == "resume")),
        AgentKind::Pi => assert!(args.contains(&session.source_path)),
        _ => {}
    }
}
macro_rules! dispatch_test {
    ($name:ident, $agent:ident, $blank:expr) => {
        #[cfg(unix)]
        #[tokio::test]
        async fn $name() {
            captured_dispatch(AgentKind::$agent, $blank).await;
        }
    };
}
dispatch_test!(parity_antigravity_initial_resume, Antigravity, false);
dispatch_test!(parity_pi_initial_resume, Pi, false);
dispatch_test!(parity_claude_initial_resume, Claude, false);
dispatch_test!(parity_codex_initial_resume, Codex, false);
dispatch_test!(parity_antigravity_blank_first_turn, Antigravity, true);
dispatch_test!(parity_pi_blank_first_turn, Pi, true);
#[cfg(unix)]
#[tokio::test]
#[ignore = "BUG: claude-blank-spawn-resumes-nonexistent-session"]
async fn parity_claude_blank_first_turn() {
    captured_dispatch(AgentKind::Claude, true).await;
}
#[cfg(unix)]
#[tokio::test]
#[ignore = "BUG: codex-blank-spawn-resumes-nonexistent-session"]
async fn parity_codex_blank_first_turn() {
    captured_dispatch(AgentKind::Codex, true).await;
}

/// Busy session with no live stdin: prompts queue at the back in FIFO order and drain in that order.
#[cfg(unix)]
async fn queue_fifo(agent: AgentKind) {
    let home = Scratch::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    mgr.set_test_bin_override(Some(PathBuf::from("/bin/true")));
    mgr.state.lock().unwrap().active.insert(
        "busy".into(),
        ActiveProcess {
            options: SessionOptions::default(),
            pid: 0,
            cwd: Some(home.0.to_string_lossy().into()),
            source_path: home.0.join("source.jsonl"),
            stdin_tx: None,
            busy: true,
            interrupted: false,
        },
    );
    for text in ["FIRST", "SECOND", "THIRD"] {
        let result = mgr
            .send_prompt("busy", agent, Some(home.0.to_str().unwrap()), text, None)
            .await
            .unwrap();
        assert_eq!(
            result.0, "queued behind active turn",
            "{agent:?}: a busy session without live stdin must queue, not run a concurrent turn"
        );
        assert!(result.1.is_some(), "{agent:?}: queue id missing");
    }
    let queued: Vec<_> = mgr
        .state
        .lock()
        .unwrap()
        .queues
        .get("busy")
        .map(|q| q.iter().map(|p| p.text.clone()).collect())
        .unwrap_or_default();
    assert_eq!(
        queued,
        ["FIRST", "SECOND", "THIRD"],
        "{agent:?}: a plain busy session must queue in FIFO order"
    );
    let expected_ids: Vec<_> = mgr.state.lock().unwrap().queues["busy"]
        .iter()
        .map(|p| p.message_id.clone())
        .collect();
    mgr.state.lock().unwrap().active.remove("busy");
    mgr.drain_next_queued("busy");
    let sent = tokio::time::timeout(Duration::from_secs(2), async {
        let mut sent = Vec::new();
        while let Some(event) = rx.recv().await {
            if let ServerEvent::PromptStatus {
                message_id, status, ..
            } = event
            {
                assert_eq!(status, "sent");
                sent.push(message_id);
                if sent.len() == 3 {
                    break;
                }
            }
        }
        sent
    })
    .await
    .unwrap();
    assert_eq!(
        sent, expected_ids,
        "{agent:?}: queued prompts must drain in original FIFO order"
    );
}
/// Force-Send after `interrupt_session` takes priority, while a plain steer appends to the back.
///
/// Matches the intentional product contract in `tests/lifecycle.rs`
/// (`interrupted_process_closes_stdin_and_force_prompt_resumes_first`).
#[cfg(unix)]
async fn queue_interrupt(agent: AgentKind) {
    let home = Scratch::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    mgr.set_test_bin_override(Some(PathBuf::from("/bin/true")));
    let mut child = Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    mgr.state.lock().unwrap().active.insert(
        "busy".into(),
        ActiveProcess {
            options: SessionOptions::default(),
            pid,
            cwd: Some(home.0.to_string_lossy().into()),
            source_path: home.0.join("source.jsonl"),
            stdin_tx: Some(stdin_tx),
            busy: true,
            interrupted: false,
        },
    );
    mgr.state
        .lock()
        .unwrap()
        .queues
        .entry("busy".into())
        .or_default()
        .push_back(QueuedPrompt {
            message_id: "older".into(),
            agent,
            cwd: None,
            text: "older queued prompt".into(),
            options: None,
        });
    mgr.interrupt_session("busy".into(), agent).await;
    assert!(
        matches!(
            rx.recv().await.unwrap(),
            ServerEvent::SessionInterrupted { ok: true, .. }
        ),
        "{agent:?}: interrupt must reach the owned process"
    );
    assert_eq!(
        stdin_rx.recv().await,
        None,
        "{agent:?}: interrupted stdin must close"
    );
    // A prompt sent while interrupted is a Force-Send: it goes ahead of the queued backlog.
    let (detail, queue_id) = mgr
        .send_prompt(
            "busy",
            agent,
            Some(home.0.to_str().unwrap()),
            "force this first",
            None,
        )
        .await
        .unwrap();
    let queued: Vec<_> = mgr
        .state
        .lock()
        .unwrap()
        .queues
        .get("busy")
        .map(|q| q.iter().map(|p| p.text.clone()).collect())
        .unwrap_or_default();
    if agent == AgentKind::Antigravity {
        // A live-stdin harness resumes its own process and keeps the backlog intact.
        assert!(
            detail.starts_with("dispatched agy"),
            "{agent:?}: interrupted agy resumes its own process: {detail}"
        );
        assert!(queue_id.is_none(), "{agent:?}: resumed agy sent directly");
        assert_eq!(
            queued,
            ["older queued prompt"],
            "{agent:?}: Force-Send must not reorder or discard the backlog"
        );
    } else {
        assert_eq!(detail, "queued behind active turn", "{agent:?}");
        assert!(queue_id.is_some(), "{agent:?}: force prompt id missing");
        assert_eq!(
            queued,
            ["force this first", "older queued prompt"],
            "{agent:?}: Force-Send must jump the queue without discarding the backlog"
        );
    }
    // A normal steer on a merely-busy session appends to the back, never jumps the queue.
    mgr.state.lock().unwrap().active.insert(
        "busy".into(),
        ActiveProcess {
            options: SessionOptions::default(),
            pid,
            cwd: Some(home.0.to_string_lossy().into()),
            source_path: home.0.join("source.jsonl"),
            stdin_tx: None,
            busy: true,
            interrupted: false,
        },
    );
    mgr.steer_session(
        "busy".into(),
        agent,
        Some(home.0.to_string_lossy().into()),
        "steer appends".into(),
        None,
    )
    .await;
    let tail: Vec<_> = mgr
        .state
        .lock()
        .unwrap()
        .queues
        .get("busy")
        .map(|q| q.iter().map(|p| p.text.clone()).collect())
        .unwrap_or_default();
    assert_eq!(
        tail.last().map(String::as_str),
        Some("steer appends"),
        "{agent:?}: a normal steer must append to the back in FIFO order: {tail:?}"
    );
    mgr.state.lock().unwrap().active.clear();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

macro_rules! queue_test {
    ($fifo:ident, $interrupted:ident, $agent:ident) => {
        #[cfg(unix)]
        #[tokio::test]
        async fn $fifo() {
            queue_fifo(AgentKind::$agent).await;
        }
        #[cfg(unix)]
        #[tokio::test]
        async fn $interrupted() {
            queue_interrupt(AgentKind::$agent).await;
        }
    };
}
queue_test!(parity_pi_queue_fifo, parity_pi_interrupt_queue, Pi);
queue_test!(
    parity_claude_queue_fifo,
    parity_claude_interrupt_queue,
    Claude
);
queue_test!(parity_codex_queue_fifo, parity_codex_interrupt_queue, Codex);

/// Antigravity's Force-Send contract: an interrupted chat resumes its own process and keeps
/// its backlog, rather than re-entering the queue like a one-shot CLI.
#[cfg(unix)]
#[tokio::test]
async fn parity_antigravity_interrupt_queue() {
    queue_interrupt(AgentKind::Antigravity).await;
}

/// Busy Antigravity with a live stdin takes new frames immediately (never queues them).
/// Matches the intentional product contract in `tests/queue.rs`
/// (`send_and_steer_bypass_queue_on_busy_live_agy`).
/// When that host's stdin is gone the same session must queue in FIFO order instead.
#[cfg(unix)]
#[tokio::test]
async fn parity_antigravity_queue_fifo() {
    let home = Scratch::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    mgr.set_test_bin_override(Some(PathBuf::from("/bin/true")));
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel();
    mgr.state.lock().unwrap().active.insert(
        "live".into(),
        ActiveProcess {
            options: SessionOptions::default(),
            pid: 0,
            cwd: Some(home.0.to_string_lossy().into()),
            source_path: home.0.join("source.jsonl"),
            stdin_tx: Some(stdin_tx),
            busy: true,
            interrupted: false,
        },
    );
    let (detail, queue_id) = mgr
        .send_prompt(
            "live",
            AgentKind::Antigravity,
            Some(home.0.to_str().unwrap()),
            "send while busy",
            None,
        )
        .await
        .unwrap();
    assert!(
        detail.starts_with("dispatched agy"),
        "a busy agy host with open stdin must take the frame now: {detail}"
    );
    assert!(queue_id.is_none(), "live delivery must not create a queue id");
    mgr.steer_session(
        "live".into(),
        AgentKind::Antigravity,
        Some(home.0.to_string_lossy().into()),
        "steer while busy".into(),
        None,
    )
    .await;
    for expected in ["send while busy", "steer while busy"] {
        let frame: serde_json::Value = serde_json::from_str(
            &stdin_rx
                .try_recv()
                .unwrap_or_else(|e| panic!("live stdin frame missing: {e}")),
        )
        .unwrap();
        assert_eq!(frame["message"]["content"], expected);
    }
    assert!(
        !mgr.state.lock().unwrap().queues.contains_key("live"),
        "live-stdin delivery must never leave a queue behind"
    );
    assert!(rx.try_recv().is_ok(), "working notification missing");

    // Same harness, but its stdin is gone: now the contract is plain FIFO queueing.
    mgr.state.lock().unwrap().active.insert(
        "hosted".into(),
        ActiveProcess {
            options: SessionOptions::default(),
            pid: 0,
            cwd: Some(home.0.to_string_lossy().into()),
            source_path: home.0.join("hosted.jsonl"),
            stdin_tx: None,
            busy: true,
            interrupted: false,
        },
    );
    for text in ["FIRST", "SECOND", "THIRD"] {
        let (detail, queue_id) = mgr
            .send_prompt(
                "hosted",
                AgentKind::Antigravity,
                Some(home.0.to_str().unwrap()),
                text,
                None,
            )
            .await
            .unwrap();
        assert_eq!(detail, "queued behind active turn");
        assert!(queue_id.is_some());
    }
    let queued: Vec<_> = mgr.state.lock().unwrap().queues["hosted"]
        .iter()
        .map(|p| p.text.clone())
        .collect();
    assert_eq!(queued, ["FIRST", "SECOND", "THIRD"]);
}

fn rich_history(agent: AgentKind, require_diff: bool) {
    use multibot_proto::MessageBlock;
    let home = Scratch::new();
    let path = home.0.join("history.jsonl");
    let patch = "*** Begin Patch\n*** Update File: note.txt\n@@\n-old\n+new\n*** End Patch";
    let rows = match agent {
        AgentKind::Claude => vec![
            json!({"type":"assistant","uuid":"tools","message":{"content":[{"type":"tool_use","id":"edit","name":"Edit","input":{"file_path":"note.txt","old_string":"old","new_string":"new"}},{"type":"tool_use","id":"plan","name":"TodoWrite","input":{"todos":[{"content":"Verify","status":"completed","activeForm":"Verifying"}]}}]}}),
            json!({"type":"user","uuid":"result","message":{"content":[{"type":"tool_result","tool_use_id":"edit","content":"Updated"},{"type":"tool_result","tool_use_id":"plan","content":"ok"}]}}),
        ],
        AgentKind::Pi => vec![
            json!({"type":"message","id":"tools","message":{"role":"assistant","content":[{"type":"toolCall","id":"edit","name":"edit","arguments":{"path":"note.txt","oldText":"old","newText":"new"}}]}}),
            json!({"type":"message","id":"result","message":{"role":"toolResult","toolCallId":"edit","content":[{"type":"text","text":"Updated"}],"isError":false}}),
        ],
        AgentKind::Codex => vec![
            json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"edit","name":"apply_patch","input":patch}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"edit","output":"Updated"}}),
            json!({"type":"response_item","payload":{"type":"function_call","call_id":"plan","name":"update_plan","arguments":json!({"plan":[{"step":"Verify","status":"completed"}]}).to_string()}}),
        ],
        AgentKind::Antigravity => vec![
            json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"state":"RUNNING","tool_name":"edit_file","tool_info":{"parameters":{"file_path":"note.txt","old_string":"old","new_string":"new"}}}}),
            json!({"event":"step_update","step_update":{"step_type":"tool","step_index":1,"state":"DONE","tool_name":"edit_file","tool_info":{"output":"Updated"}}}),
            json!({"event":"step_update","step_update":{"step_type":"tool","step_index":2,"state":"RUNNING","tool_name":"TodoWrite","tool_info":{"parameters":{"todos":[{"content":"Verify","status":"completed"}]}}}}),
            json!({"event":"result","result":{"status":"SUCCESS"}}),
        ],
        _ => unreachable!(),
    };
    fs::write(
        &path,
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let page = read_history_page(agent, &path, None, None, None, None).unwrap();
    assert!(
        page.messages
            .iter()
            .flat_map(|m| &m.blocks)
            .any(|b| matches!(
                b,
                MessageBlock::ToolUse {
                    status: ToolStatus::Completed,
                    ..
                }
            )),
        "{agent:?}: completed tool call lost: {:?}",
        page.messages
    );
    if require_diff {
        assert!(page.messages.iter().flat_map(|m| &m.blocks).any(|b| matches!(b, MessageBlock::ToolUse { diff: Some(d), .. } if d.added == 1 && d.removed == 1)), "{agent:?}: edit must show +1 -1 diff: {:?}", page.messages);
    }
    if agent != AgentKind::Pi {
        assert_eq!(page.todos.len(), 1, "{agent:?}: todo lost");
    }
}
#[test]
fn parity_antigravity_rich_history() {
    rich_history(AGENTS[0], true);
}
#[test]
fn parity_pi_rich_history() {
    rich_history(AGENTS[1], false);
}
#[test]
fn parity_claude_rich_history() {
    rich_history(AGENTS[2], true);
}
#[test]
fn parity_codex_rich_history() {
    rich_history(AGENTS[3], true);
}
#[test]
#[ignore = "BUG: pi-edit-diff-arguments-not-normalized"]
fn parity_pi_edit_diff() {
    rich_history(AGENTS[1], true);
}
#[test]
#[ignore = "BUG: claude-max-effort-rejected-despite-cli-support"]
fn parity_claude_max_effort() {
    assert!(
        validate_options(
            AgentKind::Claude,
            Some(&SessionOptions {
                effort: Some(EffortLevel::Max),
                ..Default::default()
            })
        )
        .is_ok(),
        "Claude --help accepts --effort max; composer rejects it"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn parity_interrupt_signal_preserves_existing_fifo() {
    for agent in AGENTS {
        let home = Scratch::new();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.0.clone(), tx);
        let mut child = Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        mgr.state.lock().unwrap().active.insert(
            "signal".into(),
            ActiveProcess {
                options: SessionOptions::default(),
                pid,
                cwd: None,
                source_path: home.0.join("source.jsonl"),
                stdin_tx: None,
                busy: true,
                interrupted: false,
            },
        );
        {
            let mut state = mgr.state.lock().unwrap();
            for (id, text) in [("q1", "FIRST"), ("q2", "SECOND")] {
                state
                    .queues
                    .entry("signal".into())
                    .or_default()
                    .push_back(QueuedPrompt {
                        message_id: id.into(),
                        agent,
                        cwd: None,
                        text: text.into(),
                        options: None,
                    });
            }
        }
        mgr.interrupt_session("signal".into(), agent).await;
        assert!(
            matches!(
                rx.recv().await.unwrap(),
                ServerEvent::SessionInterrupted { ok: true, .. }
            ),
            "{agent:?}"
        );
        use std::os::unix::process::ExitStatusExt;
        let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            status.signal(),
            Some(2),
            "{agent:?}: actual child must receive SIGINT"
        );
        let queued: Vec<_> = mgr.state.lock().unwrap().queues["signal"]
            .iter()
            .map(|q| q.text.clone())
            .collect();
        assert_eq!(
            queued,
            ["FIRST", "SECOND"],
            "{agent:?}: interrupt must preserve pending FIFO"
        );
        mgr.state.lock().unwrap().active.clear();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn parity_archive_kills_owned_process_for_every_harness() {
    for agent in AGENTS {
        let home = Scratch::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.0.clone(), tx);
        let mut child = Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        mgr.state.lock().unwrap().active.insert(
            "archive".into(),
            ActiveProcess {
                options: SessionOptions::default(),
                pid,
                cwd: None,
                source_path: home.0.join("source.jsonl"),
                stdin_tx: None,
                busy: false,
                interrupted: false,
            },
        );
        mgr.archive_session(
            "archive".into(),
            agent,
            home.0.join("source.jsonl").to_string_lossy().into(),
            true,
        )
        .await;
        assert!(!mgr.connected_session_ids().contains("archive"));
        assert!(
            !tokio::time::timeout(Duration::from_secs(2), child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        assert!(ArchiveStore::load(&home.0).is_archived("archive"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn parity_handover_context_delivered_once_for_each_target() {
    for agent in AGENTS {
        let home = Scratch::new();
        let source = home.0.join("source.jsonl");
        fs::write(
            &source,
            row(AgentKind::Claude, "assistant", "MEMORY_ONCE_42", "old"),
        )
        .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.0.clone(), tx);
        let _cleanup = ProcessCleanup(Arc::clone(&mgr));
        let (bin, log) = fake_agy(&home.0);
        mgr.set_test_bin_override(Some(bin));
        let previous = SessionSummary {
            id: "source".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.0.to_string_lossy().into()),
            source_path: source.to_string_lossy().into(),
            ..Default::default()
        };
        mgr.switch_harness(
            previous,
            choice(agent, "m2"),
            HandoverContext {
                turns: vec![HandoverTurn {
                    role: MessageRole::Assistant,
                    text: "MEMORY_ONCE_42".into(),
                }],
            },
        )
        .unwrap();
        let ServerEvent::HarnessSwitched { session, .. } = rx.try_recv().unwrap() else {
            panic!("missing switch")
        };
        for turn in ["FIRST", "SECOND"] {
            mgr.send_prompt(&session.id, agent, session.cwd.as_deref(), turn, None)
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while let Some(event) = rx.recv().await {
                    if matches!(
                        event,
                        ServerEvent::HistoryAppend {
                            working: Some(false),
                            ..
                        }
                    ) {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            wait_for_log_line(&log, turn).await;
            let captured = fs::read_to_string(&log).unwrap();
            assert!(captured.contains(turn), "{agent:?}: missing turn {turn}");
            // An owned Codex chat with no native thread id replays the handover on its second
            // dispatch too, until `resume <thread>` takes over (see tests/harness.rs).
            let replayed = agent == AgentKind::Codex && turn == "SECOND";
            let expected_replays = if replayed { 2 } else { 1 };
            assert_eq!(
                captured.matches("MEMORY_ONCE_42").count(),
                expected_replays,
                "{agent:?}: handover must be sent on turn 1 only ({expected_replays} dispatch(es)): {captured}"
            );
        }
    }
}

struct ProcessCleanup(Arc<ProcessManager>);
impl Drop for ProcessCleanup {
    fn drop(&mut self) {
        for pid in self
            .0
            .active_session_pids()
            .values()
            .filter(|pid| **pid > 0)
        {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(unix)]
async fn archived_send_is_rejected(agent: AgentKind) {
    let home = Scratch::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    let _cleanup = ProcessCleanup(Arc::clone(&mgr));
    mgr.set_test_bin_override(Some(PathBuf::from("/bin/true")));
    let path = mgr.resolve_session_source_path("archived", agent, Some(home.0.to_str().unwrap()));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = row(agent, "assistant", "Frozen transcript", "old");
    fs::write(&path, &bytes).unwrap();
    mgr.archive_session(
        "archived".into(),
        agent,
        path.to_string_lossy().into(),
        true,
    )
    .await;
    let result = mgr
        .send_prompt(
            "archived",
            agent,
            Some(home.0.to_str().unwrap()),
            "Do not mutate archive",
            None,
        )
        .await;
    let after = fs::read(&path).unwrap();
    assert_eq!(
        after,
        bytes.as_bytes(),
        "{agent:?}: archived transcript mutated"
    );
    assert!(
        result.is_err(),
        "{agent:?}: archived session accepted a new prompt: {result:?}"
    );
}
macro_rules! archived_test {
    ($name:ident, $agent:ident) => {
        #[cfg(unix)]
        #[tokio::test]
        #[ignore = "BUG: archived-session-still-accepts-prompts"]
        async fn $name() {
            archived_send_is_rejected(AgentKind::$agent).await;
        }
    };
}
archived_test!(parity_antigravity_archive_read_only, Antigravity);
archived_test!(parity_pi_archive_read_only, Pi);
archived_test!(parity_claude_archive_read_only, Claude);
archived_test!(parity_codex_archive_read_only, Codex);

#[cfg(unix)]
#[tokio::test]
#[ignore = "BUG: codex-new-session-discards-native-id-and-visible-reply"]
async fn parity_codex_spawn_reply_is_visible() {
    use std::os::unix::fs::PermissionsExt;
    let home = Scratch::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.0.clone(), tx);
    let _cleanup = ProcessCleanup(Arc::clone(&mgr));
    let native = home
        .0
        .join(".codex/sessions/2026/11/29/rollout-native-thread.jsonl");
    fs::create_dir_all(native.parent().unwrap()).unwrap();
    let bin = home.0.join("codex");
    let transcript = format!(
        "{}{}",
        json!({"type":"session_meta","payload":{"id":"native-thread","cwd":home.0}}),
        "\n"
    ) + &row(AgentKind::Codex, "assistant", "CODEX_REPLY_42", "reply");
    fs::write(&bin, format!("#!/bin/sh\ncat > '{}' <<'JSONL'\n{transcript}JSONL\nprintf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"native-thread\"}}' '{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"id\":\"reply\",\"text\":\"CODEX_REPLY_42\"}}}}'\n", native.display())).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    mgr.set_test_bin_override(Some(bin));
    mgr.spawn_session(
        AgentKind::Codex,
        home.0.to_string_lossy().into(),
        None,
        Some("hello".into()),
        None,
    )
    .await;
    let mut session = None;
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx.recv().await {
            match event {
                ServerEvent::SessionSpawned { session: s } => session = Some(s),
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                } => break,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(
        fs::read_to_string(&native)
            .unwrap()
            .contains("CODEX_REPLY_42"),
        "fake real-CLI boundary must write its native rollout"
    );
    let session = session.unwrap();
    let page = read_history_page(
        AgentKind::Codex,
        Path::new(&session.source_path),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(
        page.messages
            .iter()
            .any(|m| m.role == MessageRole::Assistant && m.text == "CODEX_REPLY_42"),
        "Codex replied in {native:?}, but SessionSpawned source {:?} has visible messages {:?}",
        session.source_path,
        page.messages
    );
    assert_eq!(
        MetadataStore::load(&home.0)
            .get(&session.id)
            .unwrap()
            .native_session_id
            .as_deref(),
        Some("native-thread")
    );
}

#[test]
fn parity_codex_non_git_flag() {
    for is_new in [true, false] {
        let args = build_codex_args("session", "hello", is_new, None).unwrap();
        assert!(
            args.iter().any(|a| a == "--skip-git-repo-check"),
            "Codex requires --skip-git-repo-check for ordinary non-git workspaces; argv={args:?}"
        );
    }
}
