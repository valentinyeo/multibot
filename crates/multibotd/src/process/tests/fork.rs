use super::*;
use multibot_proto::{HandoverContext, HandoverTurn, MessageRole};

const SOURCE_ID: &str = "original";

/// A chat the daemon already lists from its own metadata.
fn seed_source(home: &Path, agent: AgentKind) -> SessionSummary {
    let source = SessionSummary {
        id: SOURCE_ID.into(),
        agent,
        title: "Release planning".into(),
        cwd: Some(home.to_string_lossy().into()),
        source_path: home.join("original.jsonl").to_string_lossy().into(),
        workspace: Some("Build".into()),
        ..Default::default()
    };
    MetadataStore::update(home, |metadata| {
        metadata.sessions.insert(
            source.id.clone(),
            SessionMetaEntry {
                title: Some(source.title.clone()),
                cwd: source.cwd.clone(),
                agent: Some(agent),
                source_path: Some(source.source_path.clone()),
                workspace: source.workspace.clone(),
                ..Default::default()
            },
        );
    })
    .unwrap();
    source
}

fn context() -> HandoverContext {
    HandoverContext {
        turns: vec![
            HandoverTurn {
                role: MessageRole::User,
                text: "Which plan?".into(),
            },
            HandoverTurn {
                role: MessageRole::Assistant,
                text: "Take the blue plan".into(),
            },
        ],
    }
}

fn listed_ids(home: &Path) -> Vec<String> {
    let mut ids: Vec<_> = crate::providers::discover_all_sessions_owned(home, 50, false)
        .into_iter()
        .map(|session| session.id)
        .collect();
    ids.sort();
    ids
}

fn sorted_pair(first: &str, second: &str) -> Vec<String> {
    let mut ids = vec![first.to_string(), second.to_string()];
    ids.sort();
    ids
}

#[tokio::test]
async fn fork_adds_a_second_chat_and_leaves_the_source_untouched() {
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        let home = temp_home("fork-source");
        let source = seed_source(&home, agent);
        let source_meta =
            |home: &Path| serde_json::to_value(MetadataStore::load(home).get(SOURCE_ID)).unwrap();
        let meta_before = source_meta(&home);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);

        // A running turn must not block the fork.
        let busy = SessionSummary {
            working: true,
            ..source.clone()
        };
        let fork = mgr.fork_session(busy, context(), None, None).unwrap();

        assert_ne!(fork.id, SOURCE_ID);
        assert_eq!(fork.agent, agent);
        assert_eq!(fork.title, "Release planning (fork)");
        assert_eq!(fork.cwd, source.cwd);
        assert_eq!(fork.workspace, source.workspace);
        assert_ne!(fork.source_path, source.source_path);
        assert!(!fork.working && !fork.archived);
        assert_eq!(source_meta(&home), meta_before, "{agent:?}");
        assert!(!ArchiveStore::path(&home).exists(), "{agent:?}");
        assert_eq!(
            listed_ids(&home),
            sorted_pair(SOURCE_ID, &fork.id),
            "{agent:?}"
        );
        let page = crate::continuity::read_page(
            &home,
            &fork.id,
            agent,
            Path::new(&fork.source_path),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(page.messages.is_empty() && !page.has_more, "{agent:?}");
        assert!(rx.try_recv().is_err(), "a fork reports only its own result");
        drop(mgr);
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn only_the_first_fork_prompt_carries_the_context() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("fork-first-prompt");
    let source = seed_source(&home, AgentKind::Claude);
    let transcript = b"{\"type\":\"user\",\"message\":{\"content\":\"Which plan?\"}}\n";
    fs::write(&source.source_path, transcript).unwrap();
    let script = home.join("fake-claude");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
IFS= read -r input
printf '%s\n' "$input" >> "{}/turns-$MULTIBOT_SESSION_ID"
printf '%s\n' '{{"type":"result","subtype":"success"}}'
"#,
            home.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(script));
    let fork = mgr
        .fork_session(source.clone(), context(), None, None)
        .unwrap();

    for (session, text, carries_context) in [
        (&fork, "First fork question", true),
        (&fork, "Second fork question", false),
        (&source, "Source question", false),
    ] {
        mgr.submit_prompt(
            &session.id,
            session.agent,
            session.cwd.as_deref(),
            text,
            false,
            None,
        )
        .unwrap();
        let turn = wait_for_log_line(&home.join(format!("turns-{}", session.id)), text).await;
        assert_eq!(turn.contains("Take the blue plan"), carries_context, "{turn}");
        assert_eq!(turn.contains("[Multibot handover]"), carries_context, "{turn}");
        tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(event) = rx.recv().await {
                if matches!(
                    event,
                    ServerEvent::HistoryAppend {
                        working: Some(false),
                        ..
                    }
                ) {
                    return;
                }
            }
            panic!("the turn never ended");
        })
        .await
        .unwrap();
    }
    assert_eq!(fs::read(&source.source_path).unwrap(), transcript);
    assert!(!ArchiveStore::load(&home).is_archived(SOURCE_ID));
    remove_home_when_idle(mgr, home).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restarting_a_fork_keeps_the_source_listed() {
    let home = temp_home("fork-restart");
    let source = seed_source(&home, AgentKind::Claude);
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(std::env::current_exe().unwrap()));
    let fork = mgr.fork_session(source, context(), None, None).unwrap();
    let fork_id = fork.id.clone();
    mgr.switch_harness(
        &mgr.out_tx,
        fork,
        multibot_proto::HarnessChoice {
            agent: AgentKind::Claude,
            model: None,
            label: AgentKind::Claude.label().into(),
        },
        context(),
    )
    .await
    .unwrap();
    assert_eq!(listed_ids(&home), sorted_pair(SOURCE_ID, &fork_id));
    drop(mgr);
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn fork_rejects_shells_missing_folders_and_oversized_context() {
    let home = temp_home("fork-rejects");
    let source = seed_source(&home, AgentKind::Claude);
    let metadata = fs::read(MetadataStore::path(&home)).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let turns = |count: usize, chars: usize| HandoverContext {
        turns: vec![
            HandoverTurn {
                role: MessageRole::User,
                text: "x".repeat(chars),
            };
            count
        ],
    };
    let shell = SessionSummary {
        agent: AgentKind::Shell,
        ..source.clone()
    };
    let gone = home.join("gone").to_string_lossy().into_owned();
    let moved = SessionSummary {
        cwd: Some(gone.clone()),
        ..source.clone()
    };
    for (session, context, expected) in [
        (shell, context(), "Shell sessions cannot be forked".into()),
        (
            moved,
            context(),
            format!("Working directory does not exist: {gone}"),
        ),
        (
            source.clone(),
            turns(25, 1),
            "handover context exceeds limit".into(),
        ),
        (
            source,
            turns(1, 16_001),
            "handover context exceeds limit".to_string(),
        ),
    ] {
        let err = mgr.fork_session(session, context, None, None).unwrap_err();
        assert_eq!(err.to_string(), expected);
    }
    assert_eq!(fs::read(MetadataStore::path(&home)).unwrap(), metadata);
    assert!(!home.join(".multibot/handovers").exists());
    drop(mgr);
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn fork_picks_its_title_and_model() {
    let home = temp_home("fork-options");
    let source = SessionSummary {
        // What a transcript shows, which no CLI accepts as a model name.
        model: Some("Opus 5.5".into()),
        ..seed_source(&home, AgentKind::Claude)
    };
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let longest = "x".repeat(MAX_SESSION_TITLE_CHARS);
    for (source_title, requested, expected) in [
        ("Plan", None, "Plan (fork)".to_string()),
        ("Plan (fork)", None, "Plan (fork)".to_string()),
        ("Plan", Some("  "), "Plan (fork)".to_string()),
        ("Plan", Some("Try Sonnet"), "Try Sonnet".to_string()),
        (
            longest.as_str(),
            None,
            format!("{} (fork)", &longest[7..]),
        ),
    ] {
        let session = SessionSummary {
            title: source_title.into(),
            ..source.clone()
        };
        let fork = mgr
            .fork_session(session, context(), requested.map(str::to_string), None)
            .unwrap();
        assert_eq!(fork.title, expected);
        assert_eq!(fork.model, None);
    }
    MetadataStore::update(&home, |metadata| {
        let entry = metadata.sessions.get_mut(SOURCE_ID).unwrap();
        entry.model = Some("opus".into());
        entry.effort = Some(EffortLevel::High);
    })
    .unwrap();
    for (picked, expected) in [(None, "opus"), (Some("sonnet"), "sonnet")] {
        let options = SessionOptions {
            model: picked.map(str::to_string),
            ..Default::default()
        };
        let fork = mgr
            .fork_session(source.clone(), context(), None, Some(options))
            .unwrap();
        let metadata = MetadataStore::load(&home);
        let stored = metadata.get(&fork.id).unwrap();
        assert_eq!(fork.model.as_deref(), Some(expected));
        assert_eq!(stored.model.as_deref(), Some(expected));
        assert_eq!(stored.effort, Some(EffortLevel::High));
    }
    drop(mgr);
    fs::remove_dir_all(home).unwrap();
}
