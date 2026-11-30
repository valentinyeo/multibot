use super::*;

#[test]
fn requests_and_notifications_are_one_json_rpc_line() {
    let line = rpc_request(7, "session/prompt", prompt_params("conv", "hi"));
    assert!(line.ends_with('\n') && !line.trim_end().contains('\n'));
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["jsonrpc"], "2.0");
    assert_eq!(value["id"], 7);
    assert_eq!(value["method"], "session/prompt");
    assert_eq!(value["params"]["sessionId"], "conv");
    assert_eq!(value["params"]["prompt"][0]["type"], "text");
    assert_eq!(value["params"]["prompt"][0]["text"], "hi");

    let cancel: Value =
        serde_json::from_str(&rpc_notification("session/cancel", json!({"sessionId": "conv"})))
            .unwrap();
    assert_eq!(cancel["method"], "session/cancel");
    assert!(cancel.get("id").is_none(), "a notification carries no id");
}

#[test]
fn incoming_messages_are_told_apart() {
    let parse = |line: &str| parse_incoming(&serde_json::from_str(line).unwrap());
    // Recorded from `agy acp` 1.5.20.
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","result":{"stopReason":"end_turn","usage":{"inputTokens":1}},"id":4}"#),
        Incoming::Response {
            id: 4,
            result: Ok(json!({"stopReason":"end_turn","usage":{"inputTokens":1}})),
        }
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","error":{"code":-32602,"message":"session not found"},"id":2}"#),
        Incoming::Response {
            id: 2,
            result: Err("session not found".into()),
        }
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"c","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}"#),
        Incoming::Update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}))
    );
    assert_eq!(
        parse(r#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"options":[]}}"#),
        Incoming::Request {
            id: json!("p1"),
            method: "session/request_permission".into(),
            params: json!({"options":[]}),
        }
    );
    assert_eq!(parse(r#"{"jsonrpc":"2.0","method":"other/notice"}"#), Incoming::Ignored);
}

#[test]
fn permission_requests_get_the_full_access_answer() {
    let params = json!({"options": [
        {"optionId": "reject", "kind": "reject_once"},
        {"optionId": "once", "kind": "allow_once"},
        {"optionId": "always", "kind": "allow_always"},
    ]});
    assert_eq!(
        permission_outcome(&params),
        json!({"outcome": {"outcome": "selected", "optionId": "always"}})
    );
    assert_eq!(
        permission_outcome(&json!({"options": [{"optionId": "no", "kind": "reject_once"}]})),
        json!({"outcome": {"outcome": "cancelled"}})
    );
    let answer: Value = serde_json::from_str(&rpc_error(&json!(3), METHOD_NOT_FOUND, "nope")).unwrap();
    assert_eq!(answer["id"], 3);
    assert_eq!(answer["error"]["code"], METHOD_NOT_FOUND);
}

#[test]
fn daemon_frames_become_prompts_or_cancels() {
    let user = serde_json::to_string(
        &json!({"event":"user", "message":{"role":"user", "content":"next step"}}),
    )
    .unwrap();
    assert_eq!(parse_frame(&user), Frame::Prompt("next step".into()));
    assert_eq!(parse_frame(INTERRUPT_FRAME), Frame::Interrupt);
    assert_eq!(parse_frame("not json"), Frame::Ignored);
    assert_eq!(parse_frame(r#"{"event":"user","message":{}}"#), Frame::Ignored);
}

/// Test stubs and wrapper scripts must never be started to probe them: they would take the
/// probe for a prompt and write receipts.
#[cfg(unix)]
#[test]
fn capability_probe_never_runs_scripts() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("multibotd-acp-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("ran");
    let script = dir.join("agy");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ntouch '{}'\necho 'Start the Agent Client Protocol (ACP) stdio server'\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!probe_acp_help(&script));
    assert!(!marker.exists(), "the probe executed a script");
    assert!(!probe_acp_help(&dir.join("missing")));
    // A native binary without an `acp` subcommand prints no ACP help.
    if Path::new("/bin/true").is_file() {
        assert!(!probe_acp_help(Path::new("/bin/true")));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_failed_chat_keeps_stream_json_without_disabling_the_binary() {
    let bin = std::env::temp_dir().join(format!("multibotd-acp-known-{}", std::process::id()));
    support().failed_sessions.insert("broken-chat".into());
    assert!(known_unsupported(&bin, "broken-chat"));
    assert!(!known_unsupported(&bin, "healthy-chat"));
    support().binaries.insert(binary_key(&bin), false);
    assert!(known_unsupported(&bin, "healthy-chat"));
}
