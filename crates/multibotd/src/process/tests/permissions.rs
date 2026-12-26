use super::super::permissions::parse_claude_permission_request;
use super::*;

fn request(input: serde_json::Value) -> serde_json::Value {
    json!({"type":"control_request", "request_id":"approval-1", "request":{
        "subtype":"can_use_tool", "tool_name":"Bash", "input":input,
        "decision_reason":"Confirm this command", "permission_suggestions":[{"type":"addRules", "destination":"session", "rules":[{"toolName":"Bash", "ruleContent":"echo:*"}], "behavior":"allow"}]
    }})
}

#[test]
fn claude_permission_boundary_is_bounded_and_preserves_input() {
    let input = json!({"command":"é".repeat(5000), "description":"test"});
    let pending = parse_claude_permission_request("s", &request(input.clone()), 123).unwrap();
    assert_eq!(pending.prompt.summary.chars().count(), 1025);
    assert!(pending.prompt.summary.ends_with('…'));
    assert!(pending.prompt.detail.unwrap().chars().count() <= 4097);
    assert!(pending.prompt.can_allow_for_session);
    assert_eq!(pending.prompt.created_at_ms, 123);
    assert!(parse_claude_permission_request("s", &json!({"type":"control_request"}), 0).is_none());
    for tool in ["Edit", "Write", "Read", "Other"] {
        let mut value = request(json!({"file_path":"/repo/a.rs"}));
        value["request"]["tool_name"] = json!(tool);
        value["request"]["permission_suggestions"] = json!([]);
        let prompt = parse_claude_permission_request("s", &value, 0)
            .unwrap()
            .prompt;
        assert!(!prompt.can_allow_for_session);
        assert!(prompt.summary.contains("/repo/a.rs"));
    }
}

#[cfg(unix)]
fn fake_claude_permission(home: &Path, expected: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("fake-claude");
    let script = format!(
        r##"#!/usr/bin/env python3
import json, sys, pathlib
args = sys.argv[1:]
for key, value in [("--input-format", "stream-json"), ("--output-format", "stream-json"), ("--permission-prompt-tool", "stdio")]:
    assert args[args.index(key) + 1] == value
assert "--" not in args
assert json.loads(sys.stdin.readline()) == {{"type":"user", "message":{{"role":"user", "content":"confirm me"}}}}
print({request:?}, flush=True)
line = sys.stdin.readline()
if not line:
    sys.exit(0)
value = json.loads(line)
assert value["type"] == "control_response"
response = value["response"]
assert response["subtype"] == "success" and response["request_id"] == "approval-1"
assert response["response"] == json.loads({expected:?})
print('{{"type":"result", "subtype":"success"}}', flush=True)
assert sys.stdin.read() == ""
pathlib.Path(__file__).with_suffix(".done").write_text("ok")
"##,
        request =
            request(json!({"command":"echo safe", "description":"keep original"})).to_string()
    );
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[cfg(unix)]
async fn next_permission(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> PermissionPrompt {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap() {
                ServerEvent::PermissionRequest { prompt } => return prompt,
                ServerEvent::PromptStatus { status, detail, .. } if status == "failed" => {
                    panic!("{detail}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

#[cfg(unix)]
async fn permission_bridge_case(decision: PermissionDecision, expected: serde_json::Value) {
    let home = temp_home("claude-permission");
    let bin = fake_claude_permission(&home, &expected.to_string());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin.clone()));
    mgr.send_prompt("s", AgentKind::Claude, None, "confirm me", None, None)
        .await
        .unwrap();
    let prompt = next_permission(&mut rx).await;
    assert_eq!(prompt.summary, "echo safe");
    assert!(prompt.can_allow_for_session);
    // Reconnect listing preserves sidebar attention and replays the card.
    mgr.send_sessions_with_permissions(
        &mgr.out_tx,
        vec![SessionSummary {
            id: "s".into(),
            ..Default::default()
        }],
    );
    match rx.recv().await.unwrap() {
        ServerEvent::Sessions { sessions } => {
            assert!(sessions[0].waiting_for_permission);
            assert!(sessions[0].needs_attention);
        }
        event => panic!("{event:?}"),
    }
    assert_eq!(next_permission(&mut rx).await, prompt);
    mgr.replay_permissions("s");
    assert_eq!(next_permission(&mut rx).await, prompt);
    assert!(
        mgr.respond_permission("wrong", &prompt.request_id, decision.clone())
            .is_err()
    );
    mgr.respond_permission("s", &prompt.request_id, decision.clone())
        .unwrap();
    assert!(
        mgr.respond_permission("s", &prompt.request_id, decision)
            .is_err()
    );
    assert!(
        matches!(rx.recv().await.unwrap(), ServerEvent::PermissionResolved { session_id, request_id } if session_id == "s" && request_id == prompt.request_id)
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap() {
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                } => break,
                ServerEvent::PromptStatus { status, detail, .. } if status == "failed" => {
                    panic!("{detail}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(bin.with_extension("done")).unwrap(),
        "ok"
    );
    assert!(!mgr.is_session_busy("s"));
    assert!(mgr.state.lock().unwrap().permissions.is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn claude_permission_bridge_allow_once() {
    permission_bridge_case(PermissionDecision::AllowOnce, json!({"behavior":"allow", "updatedInput":{"command":"echo safe", "description":"keep original"}})).await;
}

#[cfg(unix)]
#[tokio::test]
async fn claude_permission_bridge_allow_for_session() {
    permission_bridge_case(PermissionDecision::AllowForSession, json!({"behavior":"allow", "updatedInput":{"command":"echo safe", "description":"keep original"}, "updatedPermissions":request(json!({}))["request"]["permission_suggestions"]})).await;
}

#[cfg(unix)]
#[tokio::test]
async fn claude_permission_bridge_deny_with_note() {
    permission_bridge_case(
        PermissionDecision::Deny {
            message: Some("Do not merge".into()),
        },
        json!({"behavior":"deny", "message":"Do not merge"}),
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn claude_permission_bridge_deny_default_message() {
    permission_bridge_case(
        PermissionDecision::Deny { message: None },
        json!({"behavior":"deny", "message":"Denied by user in Multibot"}),
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn claude_permission_stop_and_interrupt_clear_pending() {
    for interrupt in [false, true] {
        let home = temp_home("claude-permission-stop");
        let bin = fake_claude_permission(&home, "{}");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mgr = ProcessManager::new(home.clone(), tx);
        mgr.set_test_bin_override(Some(bin));
        mgr.send_prompt("s", AgentKind::Claude, None, "confirm me", None, None)
            .await
            .unwrap();
        let prompt = next_permission(&mut rx).await;
        if interrupt {
            mgr.interrupt_session("s".into(), AgentKind::Claude).await;
        } else {
            mgr.stop_session("s").await;
        }
        assert!(mgr.state.lock().unwrap().permissions.is_empty());
        assert!(
            matches!(rx.recv().await.unwrap(), ServerEvent::PermissionResolved { request_id, .. } if request_id == prompt.request_id)
        );
        assert!(
            mgr.respond_permission("s", &prompt.request_id, PermissionDecision::AllowOnce)
                .is_err()
        );
        mgr.stop_session("s").await;
        fs::remove_dir_all(home).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claude_permission_process_exit_clears_pending() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("claude-permission-exit");
    let bin = home.join("claude-exit");
    fs::write(
        &bin,
        format!(
            "#!/usr/bin/env python3\nimport sys\nsys.stdin.readline()\nprint({:?}, flush=True)\n",
            request(json!({"command":"echo safe"})).to_string()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    mgr.send_prompt("s", AgentKind::Claude, None, "confirm me", None, None)
        .await
        .unwrap();
    let prompt = next_permission(&mut rx).await;
    let resolved = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(resolved, ServerEvent::PermissionResolved { request_id, .. } if request_id == prompt.request_id)
    );
    assert!(mgr.state.lock().unwrap().permissions.is_empty());
    assert!(
        mgr.respond_permission("s", &prompt.request_id, PermissionDecision::AllowOnce)
            .is_err()
    );
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn claude_permission_result_exits_and_drains_queued_turn() {
    let home = temp_home("claude-permission-queue");
    let expected = json!({"behavior":"allow", "updatedInput":{"command":"echo safe", "description":"keep original"}});
    let bin = fake_claude_permission(&home, &expected.to_string());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin.clone()));
    mgr.send_prompt("s", AgentKind::Claude, None, "confirm me", None, None)
        .await
        .unwrap();
    let first = next_permission(&mut rx).await;
    assert!(
        mgr.send_prompt("s", AgentKind::Claude, None, "confirm me", None, None)
            .await
            .unwrap()
            .1
            .is_some()
    );
    mgr.respond_permission("s", &first.request_id, PermissionDecision::AllowOnce)
        .unwrap();
    let second = next_permission(&mut rx).await;
    assert!(mgr.is_session_busy("s"));
    mgr.respond_permission("s", &second.request_id, PermissionDecision::AllowOnce)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap() {
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                } => break,
                ServerEvent::PromptStatus { status, detail, .. } if status == "failed" => {
                    panic!("{detail}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(!mgr.is_session_busy("s"));
    assert!(mgr.state.lock().unwrap().permissions.is_empty());
    assert!(bin.with_extension("done").is_file());
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn claude_init_forced_auto_latches_host_policy_and_broadcasts_immediately() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("claude-forced-auto");
    let bin = home.join("fake-claude-policy");
    fs::write(&bin, r#"#!/usr/bin/env python3
import json, sys, pathlib
args = sys.argv[1:]
sid = args[args.index('--resume') + 1] if '--resume' in args else args[args.index('--session-id') + 1]
mode = args[args.index('--permission-mode') + 1]
pathlib.Path(__file__).with_name(sid + '.mode').write_text(mode)
print(json.dumps({'type':'system','subtype':'init','permissionMode':'auto'}), flush=True)
sys.stdin.readline()
print(json.dumps({'type':'result','subtype':'success'}), flush=True)
"#).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.set_test_bin_override(Some(bin));
    for (sid, permission, expected_mode, disabled) in [
        ("explicit-auto", Some(PermissionLevel::Auto), "auto", false),
        ("first", None, "bypassPermissions", true),
        ("second", None, "auto", true),
    ] {
        let options = permission.map(|permission| SessionOptions {
            permission: Some(permission),
            ..Default::default()
        });
        mgr.send_prompt(sid, AgentKind::Claude, None, "hello", options, None)
            .await
            .unwrap();
        let session = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let ServerEvent::SessionUpdated { session } = rx.recv().await.unwrap()
                    && session.id == sid
                    && session.effective_permission.is_some()
                {
                    break session;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(session.full_access_disabled, disabled);
        assert_eq!(session.effective_permission, Some(PermissionLevel::Auto));
        assert_eq!(
            fs::read_to_string(home.join(format!("{sid}.mode"))).unwrap(),
            expected_mode
        );
    }
    mgr.send_sessions_with_permissions(
        &mgr.out_tx,
        vec![SessionSummary {
            id: "other".into(),
            ..Default::default()
        }],
    );
    let sessions = loop {
        if let ServerEvent::Sessions { sessions } = rx.recv().await.unwrap() {
            break sessions;
        }
    };
    assert!(sessions[0].full_access_disabled);
    assert_eq!(
        sessions[0].effective_permission,
        Some(PermissionLevel::Auto)
    );
    remove_home_when_idle(mgr, home).await;
}

#[cfg(unix)]
#[tokio::test]
async fn claude_static_policy_is_reported_before_first_turn_and_clamps_launch() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("claude-static-policy");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(
        home.join(".claude/settings.json"),
        r#"{"permissions":{"disableBypassPermissionsMode":"disable"}}"#,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.send_sessions_with_permissions(
        &mgr.out_tx,
        vec![SessionSummary {
            id: "static".into(),
            ..Default::default()
        }],
    );
    let ServerEvent::Sessions { sessions } = rx.recv().await.unwrap() else {
        panic!("expected listing");
    };
    assert!(sessions[0].full_access_disabled);
    assert_eq!(
        sessions[0].effective_permission,
        Some(PermissionLevel::Auto)
    );
    let bin = home.join("fake-static-policy");
    fs::write(
        &bin,
        r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
assert args[args.index('--permission-mode') + 1] == 'auto'
sys.stdin.readline()
print(json.dumps({'type':'system','subtype':'init','permissionMode':'auto'}), flush=True)
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    mgr.set_test_bin_override(Some(bin));
    mgr.send_prompt("static", AgentKind::Claude, None, "hello", None, None)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let ServerEvent::SessionUpdated { session } = rx.recv().await.unwrap()
                && session.effective_permission == Some(PermissionLevel::Auto)
            {
                assert!(session.full_access_disabled);
                break;
            }
        }
    })
    .await
    .unwrap();
    remove_home_when_idle(mgr, home).await;
}
