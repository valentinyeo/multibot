use super::*;

#[test]
fn pi_and_cursor_dispatch_use_explicit_sessions_and_safe_prompt_separators() {
    let pi = build_pi_cursor_args(
        AgentKind::Pi,
        "session",
        Path::new("/repo/pi.jsonl"),
        None,
        "--prompt",
        false,
        None,
    )
    .unwrap();
    assert_eq!(
        pi,
        ["--print", "--session", "/repo/pi.jsonl", "--", "--prompt"]
    );
    let cursor = build_pi_cursor_args(
        AgentKind::Cursor,
        "session",
        Path::new("/repo/session.jsonl"),
        None,
        "hi",
        false,
        None,
    )
    .unwrap();
    assert!(cursor.windows(2).any(|a| a == ["--resume", "session"]));
    let new_cursor = build_pi_cursor_args(
        AgentKind::Cursor,
        "session",
        Path::new("/home/.multibot/cursor/session.jsonl"),
        None,
        "hi",
        true,
        None,
    )
    .unwrap();
    assert!(!new_cursor.iter().any(|a| a == "--resume"));
    let resumed = build_pi_cursor_args(
        AgentKind::Cursor,
        "session",
        Path::new("/home/.multibot/cursor/session.jsonl"),
        Some("native-session"),
        "hi",
        false,
        None,
    )
    .unwrap();
    assert!(
        resumed
            .windows(2)
            .any(|a| a == ["--resume", "native-session"])
    );
    assert!(
        build_pi_cursor_args(
            AgentKind::Cursor,
            "session",
            Path::new("/repo/session.jsonl"),
            Some("--bad"),
            "hi",
            false,
            None
        )
        .is_err()
    );
    assert!(
        validate_options(
            AgentKind::Pi,
            Some(&SessionOptions {
                model: Some("openai/gpt-5.4".into()),
                ..Default::default()
            })
        )
        .is_ok()
    );
    assert!(
        validate_options(
            AgentKind::Pi,
            Some(&SessionOptions {
                effort: Some(EffortLevel::High),
                ..Default::default()
            })
        )
        .is_ok()
    );
    let agent = AgentKind::Cursor;
    assert!(
        validate_options(
            agent,
            Some(&SessionOptions {
                model: Some("wrong".into()),
                ..Default::default()
            })
        )
        .is_err()
    );
}

#[test]
fn shell_options_only_choose_a_known_local_windows_shell() {
    let model = |id: &str| SessionOptions {
        model: Some(id.into()),
        ..Default::default()
    };
    for id in ["pwsh", "cmd"] {
        assert!(validate_options(AgentKind::Shell, Some(&model(id))).is_ok());
    }
    for id in ["", "bash", "PWSH", "cmd.exe", "cmd /c calc", "-pwsh"] {
        assert!(
            validate_options(AgentKind::Shell, Some(&model(id))).is_err(),
            "{id:?}"
        );
    }
    for options in [
        SessionOptions {
            effort: Some(EffortLevel::High),
            ..model("pwsh")
        },
        SessionOptions {
            permission: Some(PermissionLevel::Ask),
            ..Default::default()
        },
    ] {
        assert!(validate_options(AgentKind::Shell, Some(&options)).is_err());
    }
}

#[test]
fn default_permissions_bypass_for_claude_and_codex_with_or_without_other_options() {
    let defaults = SessionOptions::default();
    let model_only = SessionOptions {
        model: Some("custom-model".into()),
        ..Default::default()
    };
    for options in [None, Some(&defaults), Some(&model_only)] {
        for is_new in [true, false] {
            let claude = build_claude_args("session", is_new, options, false).unwrap();
            assert!(
                claude
                    .windows(2)
                    .any(|a| a == ["--permission-mode", "bypassPermissions"])
            );
            let codex = build_codex_args("session", "hello", is_new, options).unwrap();
            assert!(codex.contains(&"sandbox_mode=\"danger-full-access\"".into()));
            assert!(codex.contains(&"approval_policy=\"never\"".into()));
        }
    }
}

#[test]
fn permission_overrides_are_accepted_for_all_agent_harnesses() {
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::Cursor,
        AgentKind::Antigravity,
    ] {
        for permission in [
            PermissionLevel::FullAccess,
            PermissionLevel::Auto,
            PermissionLevel::Ask,
        ] {
            let options = SessionOptions {
                permission: Some(permission),
                ..Default::default()
            };
            assert!(
                validate_options(agent, Some(&options)).is_ok(),
                "{agent:?}: {permission:?}"
            );
        }
    }
    let agent = AgentKind::Cursor;
    let options = SessionOptions {
        effort: Some(EffortLevel::High),
        permission: Some(PermissionLevel::FullAccess),
        ..Default::default()
    };
    assert!(validate_options(agent, Some(&options)).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_and_cursor_only_bypass_permissions_when_requested_or_defaulted() {
    use std::os::unix::fs::PermissionsExt;
    for agent in [AgentKind::Antigravity, AgentKind::Cursor, AgentKind::Pi] {
        for permission in [
            None,
            Some(PermissionLevel::FullAccess),
            Some(PermissionLevel::Auto),
            Some(PermissionLevel::Ask),
        ] {
            let home = temp_home("permission-args");
            let bin = home.join("fake-agent");
            let log = home.join("argv");
            fs::write(&bin, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nif [ \"$1\" = --input-format ]; then IFS= read -r input; fi\n", log.display())).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mgr = ProcessManager::new(home.clone(), tx);
            mgr.set_test_bin_override(Some(bin));
            let options = permission.map(|permission| SessionOptions {
                permission: Some(permission),
                ..Default::default()
            });
            mgr.submit_prompt(
                "session",
                agent,
                Some(home.to_str().unwrap()),
                "hello",
                true,
                options.as_ref(),
            )
            .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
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
                panic!("missing exit event");
            })
            .await
            .unwrap();
            let args = fs::read_to_string(log).unwrap();
            let bypass = matches!(permission, None | Some(PermissionLevel::FullAccess));
            if agent == AgentKind::Antigravity {
                assert_eq!(
                    args.lines().any(|a| a == "--dangerously-skip-permissions"),
                    bypass
                );
            } else if agent == AgentKind::Cursor {
                assert_eq!(args.lines().any(|a| a == "--force"), bypass);
            } else {
                assert!(!args.contains("--force"));
                assert!(!args.contains("--dangerously-skip-permissions"));
            }
            assert!(args.ends_with("--\nhello\n") || agent == AgentKind::Antigravity);
            fs::remove_dir_all(home).unwrap();
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn codex_model_override_persists_records_turn_context_and_replays_on_resume() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("codex-model-override");
    let sink = home.join(".multibot/codex/chat.jsonl");
    let mut meta = MetadataStore::default();
    meta.sessions.insert(
        "chat".into(),
        SessionMetaEntry {
            agent: Some(AgentKind::Codex),
            source_path: Some(sink.to_string_lossy().into()),
            ..Default::default()
        },
    );
    meta.save(&home).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let mut captured = Vec::new();
    for turn in 1..=2 {
        let log = home.join(format!("argv-{turn}"));
        let script = home.join(format!("fake-codex-{turn}"));
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"native\"}}'\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        mgr.set_test_bin_override(Some(script));
        // Only the first turn carries options, like a reply sent after an app restart.
        let options = (turn == 1).then_some(SessionOptions {
            model: Some("gpt-6.3-astra".into()),
            effort: Some(EffortLevel::High),
            permission: None,
        });
        mgr.submit_prompt(
            "chat",
            AgentKind::Codex,
            Some(home.to_str().unwrap()),
            "Hello",
            turn == 1,
            options.as_ref(),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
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
            panic!("missing exit event");
        })
        .await
        .unwrap();
        captured.push(fs::read_to_string(&log).unwrap());
    }

    let picked = captured[0].lines().collect::<Vec<_>>();
    assert!(
        picked
            .windows(2)
            .any(|pair| pair == ["--model", "gpt-6.3-astra"]),
        "the picked model reaches codex exec: {}",
        captured[0]
    );
    assert!(picked.contains(&"model_reasoning_effort=\"high\""));
    assert!(!picked.contains(&"resume"));
    let stored = MetadataStore::load(&home).get("chat").cloned().unwrap();
    assert_eq!(stored.model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(stored.effort, Some(EffortLevel::High));

    let resumed = captured[1].lines().collect::<Vec<_>>();
    assert!(resumed.contains(&"resume"));
    assert!(resumed.contains(&"native"));
    assert!(
        resumed
            .windows(2)
            .any(|pair| pair == ["--model", "gpt-6.3-astra"]),
        "a turn with no options replays the persisted model: {}",
        captured[1]
    );
    assert!(resumed.contains(&"model_reasoning_effort=\"high\""));

    let rows: Vec<serde_json::Value> = fs::read_to_string(&sink)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let contexts = rows
        .iter()
        .filter(|row| row["type"] == "turn_context")
        .collect::<Vec<_>>();
    assert_eq!(
        contexts.len(),
        2,
        "one turn_context per owned turn: {rows:?}"
    );
    assert_eq!(contexts[0]["payload"]["model"], "gpt-6.3-astra");
    assert_eq!(contexts[0]["payload"]["effort"], "high");
    let first_context = rows.iter().position(|row| row["type"] == "turn_context");
    let first_user = rows.iter().position(|row| row["type"] == "response_item");
    assert!(
        first_context < first_user,
        "turn_context precedes the user message"
    );
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
pub(super) fn fake_claude_args_recorder(home: &Path) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let log = home.join("argv");
    let script = home.join("fake-claude");
    fs::write(
        &script,
        format!(
            "#!/usr/bin/env python3\nimport json, sys\nargs = sys.argv[1:]\nopen({:?}, 'w').write('\\n'.join(args))\nsys.stdin.readline()\nprint(json.dumps({{'type':'result','subtype':'success'}}), flush=True)\n",
            log.to_string_lossy().to_string()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, log)
}

#[cfg(unix)]
#[tokio::test]
async fn claude_model_override_persists_and_replays_on_options_none_turn() {
    let home = temp_home("claude-model-override");
    let transcript = home.join("claude-chat.jsonl");
    fs::write(
        &transcript,
        "{\"type\":\"user\",\"message\":{\"content\":\"prior\"}}\n",
    )
    .unwrap();
    MetadataStore::update(&home, |meta| {
        meta.sessions.insert(
            "claude-chat".into(),
            SessionMetaEntry {
                agent: Some(AgentKind::Claude),
                source_path: Some(transcript.to_string_lossy().into()),
                ..Default::default()
            },
        );
    })
    .unwrap();
    let (script, log) = fake_claude_args_recorder(&home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(script));
    let mut captured = Vec::new();
    for turn in 1..=2 {
        let options = (turn == 1).then_some(SessionOptions {
            model: Some("opus".into()),
            effort: Some(EffortLevel::High),
            permission: None,
        });
        mgr.submit_prompt(
            "claude-chat",
            AgentKind::Claude,
            Some(home.to_str().unwrap()),
            "Hello",
            false,
            options.as_ref(),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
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
            panic!("missing exit event");
        })
        .await
        .unwrap();
        captured.push(fs::read_to_string(&log).unwrap());
    }

    let picked = captured[0].lines().collect::<Vec<_>>();
    assert!(
        picked.windows(2).any(|pair| pair == ["--model", "opus"]),
        "the picked model reaches claude: {}",
        captured[0]
    );
    assert!(picked.windows(2).any(|pair| pair == ["--effort", "high"]));
    assert!(picked.contains(&"--resume"));
    let stored = MetadataStore::load(&home)
        .get("claude-chat")
        .cloned()
        .unwrap();
    assert_eq!(stored.model.as_deref(), Some("opus"));
    assert_eq!(stored.effort, Some(EffortLevel::High));

    let replayed = captured[1].lines().collect::<Vec<_>>();
    assert!(replayed.contains(&"--resume"));
    assert!(
        replayed.windows(2).any(|pair| pair == ["--model", "opus"]),
        "a turn with no options replays the persisted model: {}",
        captured[1]
    );
    assert!(replayed.windows(2).any(|pair| pair == ["--effort", "high"]));
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn set_session_options_persists_before_the_next_claude_turn() {
    let home = temp_home("claude-set-options");
    let transcript = home.join("claude-chat.jsonl");
    fs::write(
        &transcript,
        "{\"type\":\"user\",\"message\":{\"content\":\"prior\"}}\n",
    )
    .unwrap();
    let (script, log) = fake_claude_args_recorder(&home);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(script));
    let (reply_tx, mut reply_rx) = mpsc::unbounded_channel();
    mgr.set_session_options(
        &reply_tx,
        "claude-chat".into(),
        AgentKind::Claude,
        Some(transcript.to_string_lossy().into()),
        SessionOptions {
            model: Some("sonnet".into()),
            effort: Some(EffortLevel::Max),
            permission: None,
        },
    );
    let stored = MetadataStore::load(&home)
        .get("claude-chat")
        .cloned()
        .unwrap();
    assert_eq!(stored.model.as_deref(), Some("sonnet"));
    assert_eq!(stored.effort, Some(EffortLevel::Max));
    let ServerEvent::SessionUpdated { session } = reply_rx.try_recv().unwrap() else {
        panic!("expected SessionUpdated");
    };
    assert_eq!(session.model.as_deref(), Some("sonnet"));
    assert_eq!(session.effort, Some(EffortLevel::Max));

    mgr.submit_prompt(
        "claude-chat",
        AgentKind::Claude,
        Some(home.to_str().unwrap()),
        "Hello",
        false,
        None,
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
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
        panic!("missing exit event");
    })
    .await
    .unwrap();
    let args = fs::read_to_string(&log).unwrap();
    let args = args.lines().collect::<Vec<_>>();
    assert!(args.windows(2).any(|pair| pair == ["--model", "sonnet"]));
    assert!(args.windows(2).any(|pair| pair == ["--effort", "max"]));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn composer_options_map_to_provider_flags_before_prompt_separator() {
    let options = SessionOptions {
        model: Some("opus".into()),
        effort: Some(EffortLevel::High),
        permission: Some(PermissionLevel::Auto),
    };
    for is_new in [true, false] {
        let args = build_claude_args("session", is_new, Some(&options), false).unwrap();
        assert!(args.windows(2).any(|a| a == ["--model", "opus"]));
        assert!(args.windows(2).any(|a| a == ["--effort", "high"]));
        assert!(args.windows(2).any(|a| a == ["--permission-mode", "auto"]));
        for pair in [
            ["--input-format", "stream-json"],
            ["--output-format", "stream-json"],
            ["--permission-prompt-tool", "stdio"],
        ] {
            assert!(args.windows(2).any(|a| a == pair));
        }
        assert!(
            !args
                .iter()
                .any(|a| a == "--unsafe-looking prompt" || a == "--")
        );
        for (permission, sandbox, approval) in [
            (PermissionLevel::Ask, "read-only", "on-request"),
            (PermissionLevel::Auto, "workspace-write", "on-request"),
            (PermissionLevel::FullAccess, "danger-full-access", "never"),
        ] {
            let options = SessionOptions {
                model: Some("gpt-5.3-codex".into()),
                effort: Some(EffortLevel::Max),
                permission: Some(permission),
            };
            let args = build_codex_args("session", "hello", is_new, Some(&options)).unwrap();
            assert!(args.windows(2).any(|a| a == ["--model", "gpt-5.3-codex"]));
            assert!(args.contains(&"model_reasoning_effort=\"xhigh\"".to_string()));
            assert!(args.contains(&format!("sandbox_mode=\"{sandbox}\"")));
            assert!(args.contains(&format!("approval_policy=\"{approval}\"")));
            assert_eq!(&args[args.len() - 2..], ["--", "hello"]);
        }
    }
    for (permission, mode) in [
        (PermissionLevel::Ask, "default"),
        (PermissionLevel::FullAccess, "bypassPermissions"),
    ] {
        let options = SessionOptions {
            permission: Some(permission),
            ..Default::default()
        };
        let args = build_claude_args("session", false, Some(&options), false).unwrap();
        assert!(args.windows(2).any(|a| a == ["--permission-mode", mode]));
    }
}

#[test]
fn claude_model_args_normalize_display_labels_and_preserve_cli_ids() {
    for (raw, expected) in [
        ("Opus 5.5", Some("opus")),
        ("Opus 4.6", Some("opus")),
        ("Sonnet 4.6", Some("sonnet")),
        ("Haiku 4.5", Some("haiku")),
        ("Fable 4.5", Some("fable")),
        ("  oPuS\t5.5  ", Some("opus")),
        ("Sonnet\u{2003}4.6", Some("sonnet")),
        ("System default", None),
        ("Unknown model", None),
        ("", None),
        ("  \t ", None),
        ("claude-opus-4-6", Some("claude-opus-4-6")),
        ("  claude-opus-4-6  ", Some("claude-opus-4-6")),
        ("opus", Some("opus")),
        ("sonnet", Some("sonnet")),
        ("haiku", Some("haiku")),
        ("fable", Some("fable")),
    ] {
        let options = SessionOptions {
            model: Some(raw.into()),
            ..Default::default()
        };
        for is_new in [true, false] {
            let args = build_claude_args("session", is_new, Some(&options), false).unwrap();
            let model = args
                .windows(2)
                .find(|pair| pair[0] == "--model")
                .map(|pair| pair[1].as_str());
            assert_eq!(model, expected, "model {raw:?}, is_new={is_new}");
        }
    }
}

#[test]
fn claude_max_effort_and_ask_permission_are_valid_and_forwarded() {
    let options = SessionOptions {
        effort: Some(EffortLevel::Max),
        permission: Some(PermissionLevel::Ask),
        ..Default::default()
    };
    assert!(validate_options(AgentKind::Claude, Some(&options)).is_ok());
    for is_new in [true, false] {
        let args = build_claude_args("session", is_new, Some(&options), false).unwrap();
        assert!(args.windows(2).any(|a| a == ["--effort", "max"]));
        assert!(
            args.windows(2)
                .any(|a| a == ["--permission-mode", "default"])
        );
    }
}

#[tokio::test]
async fn composer_unsupported_options_fail_without_spawning_or_writing_metadata() {
    let home = temp_home("unsupported-options");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let options = SessionOptions {
        model: Some("opus".into()),
        ..Default::default()
    };
    assert!(
        mgr.send_prompt(
            "s1",
            AgentKind::Cursor,
            None,
            "hello",
            Some(options.clone()),
            None
        )
        .await
        .is_err()
    );
    mgr.spawn_session(
        &mgr.out_tx,
        AgentKind::Cursor,
        home.to_string_lossy().into(),
        None,
        Some("hello".into()),
        Some(options),
    )
    .await;
    assert!(
        matches!(rx.recv().await, Some(ServerEvent::Error { code, .. }) if code == "invalid_options")
    );
    assert!(MetadataStore::load(&home).sessions.is_empty());
    assert!(mgr.active_session_ids().is_empty());
    for model in ["", "--help", "bad\nmodel"] {
        let options = SessionOptions {
            model: Some(model.into()),
            ..Default::default()
        };
        assert!(
            mgr.send_prompt("s1", AgentKind::Claude, None, "hello", Some(options), None)
                .await
                .is_err()
        );
    }
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn cli_arg_builders_insert_double_dash_and_reject_leading_dash_session_id() {
    let c_new = build_claude_args("sess-1", true, None, false).unwrap();
    assert!(!c_new.iter().any(|a| a == "--help" || a == "--"));

    let c_res = build_claude_args("sess-1", false, None, false).unwrap();
    assert_eq!(c_res[0], "--resume");
    assert!(!c_res.iter().any(|a| a == "- bullet item" || a == "--"));

    assert!(build_claude_args("-bad", false, None, false).is_err());
    assert!(build_claude_args("", true, None, false).is_err());

    let x_new = build_codex_args("ignored", "- fix tests", true, None).unwrap();
    assert_eq!(x_new[0], "exec");
    assert_eq!(&x_new[x_new.len() - 2..], ["--", "- fix tests"]);

    let x_res = build_codex_args("codex-1", "--version", false, None).unwrap();
    assert_eq!(&x_res[..3], ["exec", "resume", "codex-1"]);
    assert!(x_new.contains(&"--skip-git-repo-check".into()));
    assert!(x_res.contains(&"--skip-git-repo-check".into()));
    assert_eq!(&x_res[x_res.len() - 2..], ["--", "--version"]);

    assert!(build_codex_args("--evil", "hello", false, None).is_err());
}

#[test]
fn antigravity_models_resolve_families_concrete_ids_and_effort_defaults() {
    assert_eq!(resolve_antigravity_model(None, None), None);
    for (family, default, max) in [
        ("gemini-4-neon", "high", "xhigh"),
        ("gemini-5-neon", "high", "xhigh"),
        ("gemini-4-carbon", "medium", "high"),
        ("gemini-5-carbon", "medium", "high"),
        ("gemini-helium", "high", "xhigh"),
        ("gemini-4-argon", "medium", "high"),
        ("gemini-4-hydrogen", "high", "xhigh"),
        ("gemini-3.8-flash", "medium", "high"),
        ("claude-opus-5-5", "high", "high"),
        ("claude-sonnet-5-5", "medium", "high"),
    ] {
        assert_eq!(
            resolve_antigravity_model(Some(family), None),
            Some(format!("{family}-{default}"))
        );
        for (effort, suffix) in [
            (EffortLevel::Low, "low"),
            (EffortLevel::Medium, "medium"),
            (EffortLevel::High, "high"),
            (EffortLevel::Max, max),
        ] {
            let expected = Some(format!("{family}-{suffix}"));
            assert_eq!(
                resolve_antigravity_model(Some(family), Some(effort)),
                expected
            );
            for old in ["low", "medium", "high", "xhigh"] {
                let concrete = format!("{family}-{old}");
                assert_eq!(
                    resolve_antigravity_model(Some(&concrete), None),
                    Some(concrete.clone())
                );
                assert_eq!(
                    resolve_antigravity_model(Some(&concrete), Some(effort)),
                    expected
                );
            }
            if family == "gemini-4-neon" {
                assert_eq!(resolve_antigravity_model(None, Some(effort)), expected);
            }
        }
    }
    for effort in [None, Some(EffortLevel::Max)] {
        assert_eq!(
            resolve_antigravity_model(Some("gemini-pro-orchestrator-neon"), effort),
            Some("gemini-pro-orchestrator-neon".into())
        );
    }
    assert_eq!(
        resolve_antigravity_model(Some("gpt-oss-120b-medium"), None),
        Some("gpt-oss-120b-medium".into())
    );
    assert_eq!(
        resolve_antigravity_model(Some("gpt-oss-120b-medium"), Some(EffortLevel::Low)),
        Some("gpt-oss-120b-low".into())
    );
}

#[test]
fn antigravity_args_forward_model_effort_permissions_and_conversation() {
    assert_eq!(
        build_antigravity_args(None, None),
        [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--dangerously-skip-permissions",
            "--print="
        ]
    );
    for (permission, flags) in [
        (None, vec!["--dangerously-skip-permissions"]),
        (
            Some(PermissionLevel::FullAccess),
            vec!["--dangerously-skip-permissions"],
        ),
        (Some(PermissionLevel::Ask), vec!["--mode", "accept-edits"]),
        (Some(PermissionLevel::Auto), vec!["--mode", "auto"]),
    ] {
        let options = SessionOptions {
            model: Some("gemini-4-hydrogen".into()),
            effort: Some(EffortLevel::Max),
            permission,
        };
        assert!(validate_options(AgentKind::Antigravity, Some(&options)).is_ok());
        assert!(validate_options(AgentKind::Codex, Some(&options)).is_ok());
        assert!(validate_options(AgentKind::Claude, Some(&options)).is_ok());
        let mut expected = vec![
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--model",
            "gemini-4-hydrogen-xhigh",
        ];
        expected.extend(flags);
        expected.extend(["--print=", "--conversation", "conv-id"]);
        assert_eq!(
            build_antigravity_args(Some("conv-id"), Some(&options)),
            expected
        );
    }
}

#[test]
fn pi_options_map_to_cli_flags() {
    for (effort, value) in [
        (EffortLevel::Low, "low"),
        (EffortLevel::Medium, "medium"),
        (EffortLevel::High, "high"),
        (EffortLevel::Max, "max"),
    ] {
        for (permission, excluded) in [
            (None, None),
            (Some(PermissionLevel::FullAccess), None),
            (Some(PermissionLevel::Ask), Some("edit,write,bash")),
            (Some(PermissionLevel::Auto), Some("bash")),
        ] {
            let options = SessionOptions {
                model: Some("custom/fast".into()),
                effort: Some(effort),
                permission,
            };
            assert!(validate_options(AgentKind::Pi, Some(&options)).is_ok());
            let args = build_pi_cursor_args(
                AgentKind::Pi,
                "pi-options",
                Path::new("/repo/pi.jsonl"),
                None,
                "--prompt",
                false,
                Some(&options),
            )
            .unwrap();
            assert!(args.windows(2).any(|a| a == ["--model", "custom/fast"]));
            assert!(args.windows(2).any(|a| a == ["--thinking", value]));
            assert_eq!(
                args.iter()
                    .position(|a| a == "--exclude-tools")
                    .map(|i| args[i + 1].as_str()),
                excluded
            );
            assert_eq!(&args[args.len() - 2..], ["--", "--prompt"]);
            assert!(validate_options(AgentKind::Cursor, Some(&options)).is_err());
        }
    }
}

#[test]
fn disabled_claude_full_access_clamps_only_bypass_requests() {
    for is_new in [true, false] {
        for (permission, mode) in [
            (None, "auto"),
            (Some(PermissionLevel::FullAccess), "auto"),
            (Some(PermissionLevel::Auto), "auto"),
            (Some(PermissionLevel::Ask), "default"),
        ] {
            let options = SessionOptions {
                permission,
                ..Default::default()
            };
            let args = build_claude_args("session", is_new, Some(&options), true).unwrap();
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["--permission-mode", mode])
            );
            assert!(!args.iter().any(|arg| arg == "bypassPermissions"));
        }
    }
}
