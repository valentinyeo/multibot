use super::*;

#[cfg(unix)]
const THREAD: &str = "0190f000-0000-7000-8000-000000000001";

/// A fake `codex app-server`. Every line it reads is logged as `IN <line>`, and every decision
/// the daemon sends back as `DECISION <result>`.
///
/// Behaviour recorded from `codex-cli 0.172.0`:
/// - `thread/start` and `thread/resume` answer with a thread and announce `thread/started`.
/// - `turn/start` answers at once with the turn it began, then reports its work as notifications.
/// - A prompt mentioning `approve-command`, `approve-file` or `ask` stops at the matching
///   approval request until the client answers it.
/// - A prompt mentioning `hold` keeps its turn open until `turn/interrupt` arrives.
/// - A prompt mentioning `fail` completes its turn with `status: "failed"`.
#[cfg(unix)]
struct FakeAppServer {
    bin: PathBuf,
    log: PathBuf,
}

#[cfg(unix)]
fn fake_app_server(home: &Path) -> FakeAppServer {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("fake-codex");
    let log = home.join("fake-codex.log");
    let script = FAKE_APP_SERVER
        .replace("@LOG@", &log.to_string_lossy())
        .replace("@THREAD@", THREAD);
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    FakeAppServer { bin, log }
}

#[cfg(unix)]
const FAKE_APP_SERVER: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys

LOG = pathlib.Path("@LOG@")
THREAD = "@THREAD@"
LOG.write_text("")


def log(kind, text):
    with LOG.open("a") as handle:
        handle.write(kind + " " + text + "\n")


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def note(method, params):
    send({"method": method, "params": params, "emittedAtMs": 1})


def answer(rid, value):
    send({"jsonrpc": "2.0", "id": rid, "result": value})


def work(turn, text):
    note("item/started", {"threadId": THREAD, "turnId": turn, "startedAtMs": 1, "item": {
        "id": "cmd-1", "type": "commandExecution", "command": "echo hi", "cwd": "/tmp",
        "commandActions": [], "status": "inProgress"}})
    note("item/completed", {"threadId": THREAD, "turnId": turn, "completedAtMs": 2, "item": {
        "id": "cmd-1", "type": "commandExecution", "command": "echo hi", "cwd": "/tmp",
        "commandActions": [], "status": "completed", "aggregatedOutput": "hi\n",
        "exitCode": 0, "durationMs": 5}})
    note("item/completed", {"threadId": THREAD, "turnId": turn, "completedAtMs": 3, "item": {
        "id": "patch-1", "type": "fileChange", "status": "completed",
        "changes": [{"path": "src/main.rs", "kind": "update",
                     "diff": "@@ -1 +1 @@\n-old\n+new\n"}]}})
    note("item/completed", {"threadId": THREAD, "turnId": turn, "completedAtMs": 4, "item": {
        "id": "reason-1", "type": "reasoning", "content": [],
        "summary": ["Read the diff before replying"]}})
    note("item/completed", {"threadId": THREAD, "turnId": turn, "completedAtMs": 5, "item": {
        "id": "msg-1", "type": "agentMessage", "text": "reply to " + text}})
    note("thread/tokenUsage/updated", {"threadId": THREAD, "turnId": turn, "tokenUsage": {
        "total": {"inputTokens": 100, "cachedInputTokens": 10, "outputTokens": 20,
                  "reasoningOutputTokens": 5, "totalTokens": 120},
        "last": {"inputTokens": 100, "cachedInputTokens": 10, "outputTokens": 20,
                 "reasoningOutputTokens": 5, "totalTokens": 120},
        "modelContextWindow": 200000}})
    note("turn/completed", {"threadId": THREAD,
                            "turn": {"id": turn, "status": "completed", "items": []}})


log("ARGV", " ".join(sys.argv[1:]))
turn = 0
expecting = None
held = None
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    log("IN", line)
    message = json.loads(line)
    method = message.get("method")
    rid = message.get("id")
    params = message.get("params") or {}
    if expecting is not None and rid == expecting[0] and "method" not in message:
        log("DECISION", json.dumps(message.get("result", message.get("error"))))
        work(expecting[1], "approval")
        expecting = None
        continue
    if method == "initialize":
        answer(rid, {"userAgent": "fake", "codexHome": "/tmp",
                     "platformFamily": "unix", "platformOs": "linux"})
    elif method == "initialized":
        pass
    elif method in ("thread/start", "thread/resume"):
        note("thread/started", {"thread": {"id": THREAD}})
        answer(rid, {"thread": {"id": THREAD}})
    elif method == "turn/start":
        turn += 1
        turn_id = "turn-" + str(turn)
        answer(rid, {"turn": {"id": turn_id}})
        note("turn/started", {"threadId": THREAD, "turn": {"id": turn_id}})
        text = "".join(part.get("text", "") for part in params.get("input") or [])
        if "approve-command" in text:
            expecting = ("approval-cmd", turn_id)
            send({"jsonrpc": "2.0", "id": "approval-cmd",
                  "method": "item/commandExecution/requestApproval",
                  "params": {"threadId": THREAD, "turnId": turn_id, "itemId": "cmd-2",
                             "startedAtMs": 1, "command": "cargo test", "cwd": "/tmp",
                             "reason": "Needs to run the tests"}})
        elif "approve-file" in text:
            expecting = ("approval-file", turn_id)
            send({"jsonrpc": "2.0", "id": "approval-file",
                  "method": "item/fileChange/requestApproval",
                  "params": {"threadId": THREAD, "turnId": turn_id, "itemId": "patch-2",
                             "startedAtMs": 1, "grantRoot": "/tmp",
                             "reason": "Writes files"}})
        elif "ask" in text:
            expecting = ("ask-1", turn_id)
            send({"jsonrpc": "2.0", "id": "ask-1",
                  "method": "item/tool/requestUserInput",
                  "params": {"threadId": THREAD, "turnId": turn_id, "itemId": "ask-item",
                             "isBlocking": True,
                             "questions": [{"id": "q1", "header": "Mode",
                                            "question": "Which mode should I use?",
                                            "options": [{"label": "Fast",
                                                         "description": "quick"}]}]}})
        elif "hold" in text:
            held = turn_id
        elif "fail" in text:
            note("turn/completed", {"threadId": THREAD, "turn": {
                "id": turn_id, "status": "failed", "items": [],
                "error": {"message": "model exploded"}}})
        else:
            work(turn_id, text)
    elif method == "turn/interrupt":
        answer(rid, {})
        if held is not None:
            note("turn/completed", {"threadId": THREAD, "turn": {
                "id": held, "status": "interrupted", "items": []}})
            held = None
"#;

#[cfg(unix)]
fn app_server_manager(
    home: &Path,
    bin: &Path,
) -> (Arc<ProcessManager>, mpsc::UnboundedReceiver<ServerEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.to_path_buf(), tx);
    mgr.set_test_bin_override(Some(bin.to_path_buf()));
    mgr.set_test_codex_app_server(Some(true));
    (mgr, rx)
}

/// Seeds a daemon-owned Codex chat the way creating one does: metadata plus a `session_meta` row.
#[cfg(unix)]
fn seed_codex_session(home: &Path, session_id: &str) -> PathBuf {
    let sink = home
        .join(".multibot/codex")
        .join(format!("{session_id}.jsonl"));
    let mut metadata = MetadataStore::default();
    metadata.sessions.insert(
        session_id.into(),
        SessionMetaEntry {
            agent: Some(AgentKind::Codex),
            source_path: Some(sink.to_string_lossy().into()),
            ..Default::default()
        },
    );
    metadata.save(home).unwrap();
    append_history_record(
        &sink,
        &json!({"type":"session_meta", "payload":{"id":session_id, "cwd":home}}),
    )
    .unwrap();
    sink
}

#[cfg(unix)]
async fn wait_until_idle(mgr: &Arc<ProcessManager>, session_id: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while mgr.is_session_busy(session_id) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{session_id} never went idle"));
}

#[cfg(unix)]
fn host_pid(mgr: &Arc<ProcessManager>, session_id: &str) -> u32 {
    let state = mgr.state.lock().unwrap();
    let process = state.active[session_id].running().unwrap();
    assert!(process.acp, "{session_id} is not hosted by a persistent host");
    process.pid
}

/// Waits until the daemon-owned transcript shows `needle`.
#[cfg(unix)]
async fn wait_until_history(path: &Path, needle: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !fs::read_to_string(path).unwrap_or_default().contains(needle) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "{needle:?} never reached {}: {:?}",
            path.display(),
            fs::read_to_string(path).unwrap_or_default()
        )
    });
}

#[cfg(unix)]
fn spawn_count(log: &Path) -> usize {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("ARGV "))
        .count()
}

#[cfg(unix)]
async fn next_permission(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> PermissionPrompt {
    tokio::time::timeout(Duration::from_secs(15), async {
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

/// A new chat opens a thread, and every piece of work the host reports lands in the transcript
/// as the native records the parser renders: command, patch, reasoning, reply and token usage.
#[cfg(unix)]
#[tokio::test]
async fn app_server_turn_mirrors_tools_reasoning_and_usage() {
    use multibot_proto::MessageBlock;
    let home = temp_home("codex-app-server-new");
    let fake = fake_app_server(&home);
    let (mgr, _rx) = app_server_manager(&home, &fake.bin);
    let sid = "codex-app-server-new";
    let sink = seed_codex_session(&home, sid);

    let (detail, queued) = mgr
        .send_prompt(
            sid,
            AgentKind::Codex,
            home.to_str(),
            "hello there",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(queued.is_none());
    assert!(detail.contains("codex app-server"), "{detail}");
    wait_until_history(&sink, "reply to hello there").await;
    wait_until_idle(&mgr, sid).await;

    let log = fs::read_to_string(&fake.log).unwrap();
    assert!(log.starts_with("ARGV app-server"), "{log}");
    assert!(log.contains("\"method\":\"initialize\""), "{log}");
    assert!(log.contains("\"method\":\"initialized\""), "{log}");
    assert!(log.contains("\"method\":\"thread/start\""), "{log}");
    assert!(log.contains("\"method\":\"turn/start\""), "{log}");
    // Full access maps onto Codex's own `never` approval and full-access sandbox.
    assert!(log.contains("\"approvalPolicy\":\"never\""), "{log}");
    assert!(
        log.contains("\"sandboxPolicy\":{\"type\":\"dangerFullAccess\"}"),
        "{log}"
    );
    assert_eq!(
        MetadataStore::load(&home)
            .get(sid)
            .unwrap()
            .native_session_id
            .as_deref(),
        Some(THREAD),
        "the native thread id must survive for the next resume"
    );

    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    let texts: Vec<&str> = page
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    assert!(texts.contains(&"hello there"), "{texts:?}");
    assert!(texts.contains(&"reply to hello there"), "{texts:?}");
    let blocks: Vec<&MessageBlock> = page
        .messages
        .iter()
        .flat_map(|message| message.blocks.iter())
        .collect();
    let tool = |name: &str| {
        blocks.iter().find_map(|block| match block {
            MessageBlock::ToolUse {
                name: got,
                summary,
                diff,
                ..
            } if got == name => Some((summary.clone(), diff.clone())),
            _ => None,
        })
    };
    let (command_summary, _) = tool("exec_command").expect("the shell command card is missing");
    assert_eq!(command_summary, "Ran echo hi");
    let (_, diff) = tool("apply_patch").expect("the file change card is missing");
    assert!(diff.is_some(), "a file change must render its diff");
    tool("Thinking").expect("the reasoning card is missing");

    let raw = fs::read_to_string(&sink).unwrap();
    assert!(raw.contains("\"total_tokens\":120"), "{raw}");
    assert!(raw.contains("\"model_context_window\":200000"), "{raw}");
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// The point of the host: the next prompt is another `turn/start` on the same warm process and
/// the same thread, instead of a cold `codex exec` per turn.
#[cfg(unix)]
#[tokio::test]
async fn app_server_follow_up_reuses_the_warm_host_and_thread() {
    let home = temp_home("codex-app-server-follow-up");
    let fake = fake_app_server(&home);
    let (mgr, _rx) = app_server_manager(&home, &fake.bin);
    let sid = "codex-app-server-follow-up";
    let sink = seed_codex_session(&home, sid);

    mgr.send_prompt(sid, AgentKind::Codex, home.to_str(), "first", None, None)
        .await
        .unwrap();
    wait_until_idle(&mgr, sid).await;
    let pid = host_pid(&mgr, sid);
    let (detail, queued) = mgr
        .send_prompt(sid, AgentKind::Codex, home.to_str(), "second", None, None)
        .await
        .unwrap();
    assert!(queued.is_none(), "the warm host must take it: {detail}");
    wait_until_idle(&mgr, sid).await;

    assert_eq!(host_pid(&mgr, sid), pid, "the follow-up launched a new host");
    assert_eq!(spawn_count(&fake.log), 1);
    let log = fs::read_to_string(&fake.log).unwrap();
    assert_eq!(log.matches("\"method\":\"turn/start\"").count(), 2, "{log}");
    assert!(!log.contains("thread/resume"), "{log}");
    for turn in log
        .lines()
        .filter(|line| line.contains("\"method\":\"turn/start\""))
    {
        assert!(turn.contains(THREAD), "{turn}");
    }
    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    let texts: Vec<&str> = page
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    assert!(texts.contains(&"reply to second"), "{texts:?}");
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// A failed turn reports itself and leaves the host warm for the next prompt.
#[cfg(unix)]
#[tokio::test]
async fn app_server_failed_turn_keeps_the_host_warm() {
    let home = temp_home("codex-app-server-failed");
    let fake = fake_app_server(&home);
    let (mgr, mut rx) = app_server_manager(&home, &fake.bin);
    let sid = "codex-app-server-failed";
    seed_codex_session(&home, sid);

    mgr.send_prompt(sid, AgentKind::Codex, home.to_str(), "please fail", None, None)
        .await
        .unwrap();
    let failure = tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = rx.recv().await {
            if let ServerEvent::PromptStatus {
                status, detail, ..
            } = event
                && status == "failed"
            {
                return detail;
            }
        }
        panic!("no failure reported")
    })
    .await
    .unwrap();
    assert!(failure.contains("model exploded"), "{failure}");
    wait_until_idle(&mgr, sid).await;
    let pid = host_pid(&mgr, sid);
    mgr.send_prompt(sid, AgentKind::Codex, home.to_str(), "try again", None, None)
        .await
        .unwrap();
    wait_until_idle(&mgr, sid).await;
    assert_eq!(host_pid(&mgr, sid), pid);
    assert_eq!(spawn_count(&fake.log), 1);
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// Approvals arrive as server requests, surface as the same card Claude's do, and the answer goes
/// back as the exact JSON-RPC result the schema asks for.
#[cfg(unix)]
#[tokio::test]
async fn app_server_approvals_answer_in_the_codex_schema() {
    let home = temp_home("codex-app-server-approvals");
    let fake = fake_app_server(&home);
    let (mgr, mut rx) = app_server_manager(&home, &fake.bin);
    let sid = "codex-app-server-approvals";
    seed_codex_session(&home, sid);

    // A command approval, allowed once.
    mgr.send_prompt(
        sid,
        AgentKind::Codex,
        home.to_str(),
        "approve-command please",
        None,
        None,
    )
    .await
    .unwrap();
    let prompt = next_permission(&mut rx).await;
    assert_eq!(prompt.agent, AgentKind::Codex);
    assert_eq!(prompt.tool_name, "Bash");
    assert_eq!(prompt.summary, "cargo test");
    assert_eq!(prompt.reason.as_deref(), Some("Needs to run the tests"));
    assert!(prompt.can_allow_for_session);
    assert_eq!(prompt.request_id, "approval-cmd");
    mgr.respond_permission(sid, &prompt.request_id, PermissionDecision::AllowOnce)
        .unwrap();
    wait_for_log_line(&fake.log, "DECISION {\"decision\": \"accept\"}").await;
    wait_until_idle(&mgr, sid).await;

    // A file change, allowed for the rest of the session.
    mgr.send_prompt(
        sid,
        AgentKind::Codex,
        home.to_str(),
        "approve-file please",
        None,
        None,
    )
    .await
    .unwrap();
    let prompt = next_permission(&mut rx).await;
    assert_eq!(prompt.tool_name, "FileChange");
    assert!(prompt.summary.contains("/tmp"), "{:?}", prompt.summary);
    mgr.respond_permission(sid, &prompt.request_id, PermissionDecision::AllowForSession)
        .unwrap();
    wait_for_log_line(&fake.log, "DECISION {\"decision\": \"acceptForSession\"}").await;
    wait_until_idle(&mgr, sid).await;

    // A question has no session answer, and answering frees the tool instead of hanging it.
    mgr.send_prompt(
        sid,
        AgentKind::Codex,
        home.to_str(),
        "ask me something",
        None,
        None,
    )
    .await
    .unwrap();
    let prompt = next_permission(&mut rx).await;
    assert_eq!(prompt.tool_name, "AskUserQuestion");
    assert_eq!(prompt.summary, "Which mode should I use?");
    assert!(!prompt.can_allow_for_session);
    assert!(
        mgr.respond_permission(sid, &prompt.request_id, PermissionDecision::AllowForSession)
            .is_err()
    );
    mgr.respond_permission(sid, &prompt.request_id, PermissionDecision::Deny { message: None })
        .unwrap();
    wait_for_log_line(&fake.log, "DECISION {\"answers\": {}}").await;
    wait_until_idle(&mgr, sid).await;

    // Denying a command resumes the turn instead of leaving the card behind.
    mgr.send_prompt(
        sid,
        AgentKind::Codex,
        home.to_str(),
        "approve-command again",
        None,
        None,
    )
    .await
    .unwrap();
    let prompt = next_permission(&mut rx).await;
    mgr.respond_permission(
        sid,
        &prompt.request_id,
        PermissionDecision::Deny {
            message: Some("not now".into()),
        },
    )
    .unwrap();
    wait_for_log_line(&fake.log, "DECISION {\"decision\": \"decline\"}").await;
    wait_until_idle(&mgr, sid).await;
    {
        let state = mgr.state.lock().unwrap();
        assert!(
            state.permissions.is_empty(),
            "a resolved approval leaked: {:?}",
            state.permissions.keys().collect::<Vec<_>>()
        );
    }
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// Stop ends the host, and the chat takes its next prompt on a fresh one that resumes the thread.
#[cfg(unix)]
#[tokio::test]
async fn app_server_interrupt_stops_the_host_and_resumes_the_thread() {
    let home = temp_home("codex-app-server-interrupt");
    let fake = fake_app_server(&home);
    let (mgr, _rx) = app_server_manager(&home, &fake.bin);
    let sid = "codex-app-server-interrupt";
    seed_codex_session(&home, sid);

    mgr.send_prompt(sid, AgentKind::Codex, home.to_str(), "hold on", None, None)
        .await
        .unwrap();
    wait_for_log_line(&fake.log, "\"method\":\"turn/start\"").await;
    let pid = host_pid(&mgr, sid);
    let event = mgr.interrupt_session(sid.into(), AgentKind::Codex).await;
    assert!(
        matches!(event, ServerEvent::SessionInterrupted { ok: true, .. }),
        "{event:?}"
    );
    tokio::time::timeout(Duration::from_secs(30), async {
        while Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the host outlived Stop");

    mgr.send_prompt(sid, AgentKind::Codex, home.to_str(), "after stop", None, None)
        .await
        .unwrap();
    wait_for_log_line(&fake.log, "after stop").await;
    wait_until_idle(&mgr, sid).await;
    let log = fs::read_to_string(&fake.log).unwrap();
    assert!(log.contains("\"method\":\"thread/resume\""), "{log}");
    assert!(log.contains(THREAD), "{log}");
    assert_ne!(host_pid(&mgr, sid), pid);
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}

/// A binary that cannot open the protocol falls back to `codex exec` for the same prompt.
#[cfg(unix)]
#[tokio::test]
async fn failed_handshake_falls_back_to_codex_exec() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("codex-app-server-fallback");
    let bin = home.join("fake-codex-old");
    let log = home.join("fake-codex-old.log");
    let script = r#"#!/usr/bin/env python3
import json, pathlib, sys
LOG = pathlib.Path("@LOG@")
with LOG.open("a") as handle:
    handle.write("ARGV " + " ".join(sys.argv[1:]) + "\n")
if "app-server" in sys.argv:
    sys.exit(1)
print(json.dumps({"type": "thread.started", "thread_id": "native-thread"}))
print(json.dumps({"type": "item.completed", "item": {
    "id": "msg-1", "type": "agent_message", "text": "exec reply"}}))
print(json.dumps({"type": "turn.completed",
                  "usage": {"input_tokens": 10, "output_tokens": 2}}))
"#
    .replace("@LOG@", &log.to_string_lossy());
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let (mgr, mut rx) = app_server_manager(&home, &bin);
    mgr.enable_queue_snapshots();
    let sid = "codex-app-server-fallback";
    let sink = seed_codex_session(&home, sid);

    let (detail, queued) = mgr
        .send_prompt(sid, AgentKind::Codex, home.to_str(), "hello", None, None)
        .await
        .unwrap();
    assert!(queued.is_none());
    assert!(detail.contains("codex app-server"), "{detail}");
    wait_for_log_line(&log, "ARGV exec").await;
    wait_until_idle(&mgr, sid).await;

    let spawns: Vec<String> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("ARGV "))
        .map(String::from)
        .collect();
    assert_eq!(spawns.len(), 2, "{spawns:?}");
    assert!(spawns[0].starts_with("ARGV app-server"), "{spawns:?}");
    assert!(spawns[1].contains("--json"), "{spawns:?}");
    assert_eq!(
        MetadataStore::load(&home)
            .get(sid)
            .unwrap()
            .native_session_id
            .as_deref(),
        Some("native-thread")
    );
    let page = read_history_page(AgentKind::Codex, &sink, None, None, None, None).unwrap();
    assert!(
        page.messages
            .iter()
            .any(|message| message.text == "exec reply"),
        "{:?}",
        page.messages
    );
    let raw = fs::read_to_string(&sink).unwrap();
    assert_eq!(
        raw.matches("\"text\":\"hello\"").count(),
        1,
        "the prompt must reach the fallback exactly once: {raw}"
    );
    assert!(raw.contains("\"total_tokens\":12"), "{raw}");
    let snapshots: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            ServerEvent::PromptQueueSnapshot { items, .. } => Some(items),
            _ => None,
        })
        .collect();
    assert!(
        snapshots.iter().all(Vec::is_empty),
        "an already-dispatched prompt must never return to the tray: {snapshots:?}"
    );
    // The binary is known not to speak the protocol; later chats skip the attempt.
    assert!(!mgr.codex_app_server_enabled(&bin, "another-chat"));
    mgr.stop_session(sid).await;
    let _ = fs::remove_dir_all(&home);
}
