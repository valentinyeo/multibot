#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let path = PathBuf::from(format!(
            "/tmp/mbh-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(path.join(".local/bin")).unwrap();
        Self(path)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
}
impl Client {
    fn start(home: &Home) -> Self {
        Self::start_binary(home, std::path::Path::new(env!("CARGO_BIN_EXE_multibotd")))
    }
    fn start_binary(home: &Home, binary: &std::path::Path) -> Self {
        let mut child = Command::new(binary)
            .arg("--stdio")
            .env("HOME", &home.0)
            .env("MULTIBOT_HUB_IDLE_MS", "500")
            .env("MULTIBOT_AGY_ACP", "0")
            .env_remove("MULTIBOT_DISABLE_HUB")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("TMUX")
            .env("TMUX_TMPDIR", &home.0)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", home.0.join(".local/bin").display()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
        }
    }
    async fn send(&mut self, value: Value) {
        self.input
            .as_mut()
            .unwrap()
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn event(&mut self, op: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let line = self
                    .output
                    .next_line()
                    .await
                    .unwrap()
                    .expect("daemon closed stdout");
                let event: Value = serde_json::from_str(&line).unwrap();
                assert_ne!(event["event"], "error", "{event}");
                if event["event"] == op {
                    return event;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {op}"))
    }
    async fn hello(&mut self) -> Value {
        self.send(json!({"op":"hello","client_version":"0.1.0"}))
            .await;
        self.event("hello_ack").await
    }
    async fn close(mut self) {
        self.input.take();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

async fn wait_stopped(home: &Home) {
    // A socket connection is not needed to observe idle shutdown (and would reset its timer).
    tokio::time::timeout(Duration::from_secs(3), async {
        while home.0.join(".multibot/hub.sock").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("hub did not stop after its idle grace period");
}

#[tokio::test]
async fn clients_share_hub_and_eof_drains_hello_and_ping() {
    let home = Home::new();
    let (mut a, mut b) = (Client::start(&home), Client::start(&home));
    let (ha, hb) = tokio::join!(a.hello(), b.hello());
    assert_eq!(ha["pid"], hb["pid"]);
    assert_ne!(ha["pid"].as_u64().unwrap(), a.child.id().unwrap() as u64);
    assert_eq!(ha["binary_hash"].as_str().unwrap().len(), 12);
    assert_eq!(
        fs::metadata(home.0.join(".multibot"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(home.0.join(".multibot/hub.sock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    a.send(json!({"op":"hello","client_version":"0.1.0"})).await;
    a.send(json!({"op":"ping","nonce":42})).await;
    a.input.take();
    a.event("hello_ack").await;
    assert_eq!(a.event("pong").await["nonce"], 42);
    a.close().await;
    b.close().await;
    wait_stopped(&home).await;
}

#[tokio::test]
async fn live_messages_queue_and_watch_refcounts_survive_other_client_leaving() {
    let home = Home::new();
    let fake = home.0.join(".local/bin/codex");
    fs::write(
        &fake,
        r#"#!/bin/sh
IFS= read -r release < "$HOME/gate"
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"Shared live reply"}}'
"#,
    )
    .unwrap();
    fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(home.0.join("gate"))
            .status()
            .unwrap()
            .success()
    );
    let (mut a, mut b, mut sidebar) = (
        Client::start(&home),
        Client::start(&home),
        Client::start(&home),
    );
    a.hello().await;
    b.hello().await;
    sidebar.hello().await;
    a.send(json!({"op":"spawn_session","agent":"codex","cwd":home.0,"title":"Shared"}))
        .await;
    let session = a.event("session_spawned").await["session"].clone();
    let id = session["id"].as_str().unwrap();
    let watch = json!({"op":"watch_session","session_id":id,"source_path":session["source_path"],"agent":"codex"});
    a.send(watch.clone()).await;
    a.event("history").await;
    b.send(watch.clone()).await;
    b.event("history").await;
    sidebar.send(json!({"op":"watch_directory"})).await;
    sidebar.send(json!({"op":"ping","nonce":1})).await;
    sidebar.event("pong").await;
    a.send(json!({"op":"send_prompt","session_id":id,"agent":"codex","cwd":home.0,"text":"Shared user message"})).await;
    a.event("send_accepted").await;
    let mut saw_working = false;
    let mut saw_user = false;
    while !saw_working || !saw_user {
        let ev = b.event("history_append").await;
        saw_working |= ev["working"] == true;
        saw_user |= ev["messages"].to_string().contains("Shared user message");
    }
    assert_eq!(sidebar.event("history_append").await["working"], true);
    // Reopening a busy chat must deliver both history and its current working state.
    b.send(watch.clone()).await;
    b.event("history").await;
    assert_eq!(b.event("history_append").await["working"], true);
    a.send(json!({"op":"send_prompt","session_id":id,"agent":"codex","cwd":home.0,"text":"Queued message"})).await;
    assert!(a.event("send_accepted").await["queue_id"].is_string());
    assert_eq!(b.event("prompt_status").await["status"], "queued");
    let mut late = Client::start(&home);
    late.hello().await;
    late.send(watch).await;
    assert_eq!(late.event("prompt_status").await["status"], "queued");
    late.close().await;
    a.send(json!({"op":"unwatch_session","session_id":id}))
        .await;
    a.close().await;
    // The shared watcher must remain attached after A's unwatch and disconnect.
    let gate = home.0.join("gate");
    tokio::task::spawn_blocking(move || fs::write(gate, "go\n").unwrap())
        .await
        .unwrap();
    let mut reply = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !reply {
            let ev = b.event("history_append").await;
            let messages = ev["messages"].to_string();
            reply |= messages.contains("Shared live reply");
        }
    })
    .await
    .unwrap();
    // The queued second turn also uses the shared manager.
    let gate = home.0.join("gate");
    tokio::task::spawn_blocking(move || fs::write(gate, "go\n").unwrap())
        .await
        .unwrap();
    b.close().await;
    sidebar.close().await;
    wait_stopped(&home).await;
}

#[tokio::test]
async fn replies_are_private_but_renames_and_archives_reach_all_subscribers() {
    let home = Home::new();
    let (mut a, mut b, mut unrelated) = (
        Client::start(&home),
        Client::start(&home),
        Client::start(&home),
    );
    a.hello().await;
    b.hello().await;
    unrelated.hello().await;
    b.send(json!({"op":"watch_directory"})).await;
    b.send(json!({"op":"ping","nonce":1})).await;
    b.event("pong").await;
    a.send(json!({"op":"spawn_session","agent":"codex","cwd":home.0,"title":"Before"}))
        .await;
    let s = a.event("session_spawned").await["session"].clone();
    b.event("session_spawned").await;
    a.send(json!({"op":"rename_session","session_id":s["id"],"agent":"codex","source_path":s["source_path"],"title":"After"})).await;
    assert_eq!(
        a.event("session_updated").await["session"]["title"],
        "After"
    );
    assert_eq!(
        b.event("session_updated").await["session"]["title"],
        "After"
    );
    a.send(json!({"op":"archive_session","session_id":s["id"],"agent":"codex","source_path":s["source_path"],"kill_process":false})).await;
    assert_eq!(a.event("session_archived").await["archived"], true);
    assert_eq!(b.event("session_archived").await["archived"], true);
    a.send(json!({"op":"unarchive_session","session_id":s["id"]}))
        .await;
    assert_eq!(a.event("session_archived").await["archived"], false);
    assert_eq!(b.event("session_archived").await["archived"], false);
    b.send(json!({"op":"unwatch_directory"})).await;
    b.send(json!({"op":"ping","nonce":10})).await;
    b.event("pong").await;
    a.send(json!({"op":"list_sessions","include_archived":true}))
        .await;
    a.event("sessions").await;
    a.send(json!({"op":"ping","nonce":99})).await;
    assert_eq!(a.event("pong").await["nonce"], 99);
    a.send(json!({"op":"rename_session","session_id":s["id"],"agent":"codex","source_path":s["source_path"],"title":" "})).await;
    let line = tokio::time::timeout(Duration::from_secs(2), a.output.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let error: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(error["event"], "error");
    assert_eq!(error["code"], "invalid_title");
    // Neither a request-specific reply nor an unrelated session event may escape.
    assert!(
        tokio::time::timeout(Duration::from_millis(100), unrelated.output.next_line())
            .await
            .is_err()
    );
    b.send(json!({"op":"ping","nonce":2})).await;
    loop {
        let line = tokio::time::timeout(Duration::from_secs(2), b.output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        assert_ne!(event["event"], "sessions");
        assert_ne!(event["event"], "error");
        if event["event"] == "pong" {
            assert_eq!(event["nonce"], 2);
            break;
        }
    }
    a.close().await;
    b.close().await;
    unrelated.close().await;
    wait_stopped(&home).await;
}

#[tokio::test]
async fn staged_secrets_are_announced_only_to_the_client_that_sent_them() {
    let home = Home::new();
    let (mut a, mut b) = (Client::start(&home), Client::start(&home));
    a.hello().await;
    b.hello().await;
    b.send(json!({"op":"watch_directory"})).await;
    settle(&mut b).await;
    a.send(json!({"op":"stage_secrets","request_id":"r1","secrets":[{"name":"DB_URL","value":"a private value"}]}))
        .await;
    let staged = a.event("secrets_staged").await;
    assert_eq!(staged["request_id"], "r1");
    assert!(!staged.to_string().contains("a private value"));
    let path = staged["references"][0]["path"].as_str().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "a private value");
    b.send(json!({"op":"ping","nonce":2})).await;
    loop {
        let line = tokio::time::timeout(Duration::from_secs(2), b.output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        assert_ne!(event["event"], "secrets_staged");
        if event["event"] == "pong" && event["nonce"] == 2 {
            break;
        }
    }
    a.close().await;
    b.close().await;
    wait_stopped(&home).await;
}

/// A runnable daemon whose hash differs from the one under test.
fn old_binary(home: &Home) -> PathBuf {
    use std::io::Write;
    let path = home.0.join("old-multibotd");
    fs::copy(env!("CARGO_BIN_EXE_multibotd"), &path).unwrap();
    // An ELF trailer changes the deployed hash while keeping a runnable old daemon.
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"old-deployment")
        .unwrap();
    path
}

#[tokio::test]
async fn a_different_binary_replaces_an_idle_hub_without_interrupting_busy_work() {
    let home = Home::new();
    let old_binary = old_binary(&home);
    let fake = home.0.join(".local/bin/agy");
    fs::write(
        &fake,
        r#"#!/usr/bin/python3
import json, os, sys
json.loads(sys.stdin.readline())
with open(os.path.join(os.environ['HOME'], 'gate')) as gate:
    gate.readline()
print('{"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"reply"}}', flush=True)
print('{"event":"result","result":{"status":"SUCCESS"}}', flush=True)
assert sys.stdin.read() == ''
"#,
    )
    .unwrap();
    fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(home.0.join("gate"))
            .status()
            .unwrap()
            .success()
    );
    let mut old = Client::start_binary(&home, &old_binary);
    let before = old.hello().await;
    old.send(
        json!({"op":"spawn_session","agent":"antigravity","cwd":home.0,"initial_prompt":"Keep running"}),
    )
    .await;
    old.event("session_spawned").await;
    let mut current = Client::start(&home);
    let busy = current.hello().await;
    assert_eq!(
        before["pid"], busy["pid"],
        "a busy hub must not be replaced"
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(current.hello().await["pid"], before["pid"]);
    let gate = home.0.join("gate");
    tokio::task::spawn_blocking(move || fs::write(gate, "go\n").unwrap())
        .await
        .unwrap();
    // No new connection or replacement request: the mismatch must retire the hub
    // once the gated turn finishes, even with both bridges still connected.
    wait_stopped(&home).await;
    let mut replacement = Client::start(&home);
    let after = replacement.hello().await;
    assert_ne!(before["pid"], after["pid"]);
    assert_ne!(
        after["pid"].as_u64().unwrap(),
        replacement.child.id().unwrap() as u64,
        "replacement must remain hub-backed"
    );
    assert_ne!(before["binary_hash"], after["binary_hash"]);
    old.close().await;
    current.close().await;
    replacement.close().await;
    wait_stopped(&home).await;
}

#[tokio::test]
async fn a_different_binary_replaces_a_hub_with_an_idle_persistent_chat() {
    let home = Home::new();
    let old_binary = old_binary(&home);
    let fake = home.0.join(".local/bin/agy");
    fs::write(
        &fake,
        r#"#!/usr/bin/python3
import json, os, sys
json.loads(sys.stdin.readline())
with open(os.path.join(os.environ['HOME'], 'agent-pid'), 'w') as marker:
    marker.write(str(os.getpid()))
print('{"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"reply"}}', flush=True)
print('{"event":"result","result":{"status":"SUCCESS"}}', flush=True)
assert sys.stdin.read() == ''
"#,
    )
    .unwrap();
    fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut old = Client::start_binary(&home, &old_binary);
    let before = old.hello().await;
    old.send(json!({"op":"spawn_session","agent":"antigravity","cwd":home.0,"initial_prompt":"Finish but stay connected"})).await;
    let session = old.event("session_spawned").await["session"].clone();
    let history = PathBuf::from(session["source_path"].as_str().unwrap());
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let stream = tokio::net::UnixStream::connect(home.0.join(".multibot/hub.sock"))
                .await
                .unwrap();
            let (read, mut write) = stream.into_split();
            // Old bridges send no hash. They must still be accepted without retiring the hub.
            write
                .write_all(b"{\"__hub_op\":\"handshake\"}\n")
                .await
                .unwrap();
            let line = BufReader::new(read)
                .lines()
                .next_line()
                .await
                .unwrap()
                .unwrap();
            if serde_json::from_str::<Value>(&line).unwrap()["busy"] == false {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("persistent host never became idle");
    // Let a mistakenly scheduled retirement fire before checking compatibility.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(old.hello().await["pid"], before["pid"]);
    let transcript = fs::read_to_string(&history).unwrap();
    assert!(transcript.contains("Finish but stay connected"));
    let agent_pid: i32 = fs::read_to_string(home.0.join("agent-pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        unsafe { libc::kill(agent_pid, 0) },
        0,
        "idle host must still be alive"
    );

    let mut replacement = Client::start(&home);
    let after = replacement.hello().await;
    assert_ne!(before["pid"], after["pid"]);
    assert_ne!(before["binary_hash"], after["binary_hash"]);
    assert_ne!(
        after["pid"].as_u64().unwrap(),
        replacement.child.id().unwrap() as u64
    );
    assert_eq!(fs::read_to_string(&history).unwrap(), transcript);
    old.close().await;
    replacement.close().await;
    wait_stopped(&home).await;
}

/// The turns the fake agent ran, as `[prompt, daemon binary that started it]`.
async fn turns_once(home: &Home, count: usize) -> Vec<[String; 2]> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let log = fs::read_to_string(home.0.join("turns")).unwrap_or_default();
            if log.lines().count() >= count {
                return log
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the agent never ran {count} turns"))
}

/// An upgrade while a turn runs: the old hub starts nothing new, leaves once that turn ends, and
/// the installed hub sends the waiting prompt with no client connected.
#[tokio::test]
async fn a_retiring_hub_hands_waiting_prompts_to_the_installed_one() {
    use std::io::{BufRead, Write};
    let home = Home::new();
    let old_binary = old_binary(&home);
    // The desktop installs an upgrade by moving this link to the new versioned file.
    fs::create_dir_all(home.0.join(".multibot")).unwrap();
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_multibotd"),
        home.0.join(".multibot/multibotd"),
    )
    .unwrap();
    let fake = home.0.join(".local/bin/agy");
    fs::write(
        &fake,
        r#"#!/usr/bin/python3
import json, os, sys
home = os.environ['HOME']
text = json.loads(sys.stdin.readline())['message']['content']
with open(os.path.join(home, 'turns'), 'a') as turns:
    turns.write(json.dumps([text, os.environ['MULTIBOT_BIN']]) + '\n')
if text == 'Hold the old hub':
    with open(os.path.join(home, 'gate')) as gate:
        gate.readline()
print('{"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"reply"}}', flush=True)
print('{"event":"result","result":{"status":"SUCCESS"}}', flush=True)
assert sys.stdin.read() == ''
"#,
    )
    .unwrap();
    fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(home.0.join("gate"))
            .status()
            .unwrap()
            .success()
    );
    let mut old = Client::start_binary(&home, &old_binary);
    let before = old.hello().await;
    old.send(json!({"op":"spawn_session","agent":"antigravity","cwd":home.0}))
        .await;
    let idle = old.event("session_spawned").await["session"].clone();
    let idle = idle["id"].as_str().unwrap();
    old.send(json!({"op":"spawn_session","agent":"antigravity","cwd":home.0,"initial_prompt":"Hold the old hub"}))
        .await;
    old.event("session_spawned").await;
    turns_once(&home, 1).await;

    let mut upgrade =
        std::os::unix::net::UnixStream::connect(home.0.join(".multibot/hub.sock")).unwrap();
    writeln!(
        upgrade,
        "{}",
        json!({"__hub_op":"handshake","binary_hash":"new-binary"})
    )
    .unwrap();
    let mut reply = String::new();
    std::io::BufReader::new(&upgrade)
        .read_line(&mut reply)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&reply).unwrap()["busy"],
        true
    );
    drop(upgrade);

    old.send(json!({"op":"send_prompt","session_id":idle,"agent":"antigravity","cwd":home.0,"text":"Run after the upgrade"}))
        .await;
    let accepted = old.event("send_accepted").await;
    assert!(accepted["queue_id"].is_string(), "{accepted}");
    assert_eq!(accepted["detail"], "hub upgrading; queued for new daemon");
    let queue = home.0.join(format!(".multibot/queues/{idle}.json"));
    assert!(queue.is_file());
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(old.hello().await["pid"], before["pid"]);
    assert_eq!(
        turns_once(&home, 1).await.len(),
        1,
        "a retiring hub must not start a turn, even in an idle chat"
    );

    old.close().await;
    let gate = home.0.join("gate");
    tokio::task::spawn_blocking(move || fs::write(gate, "go\n").unwrap())
        .await
        .unwrap();
    let turns = turns_once(&home, 2).await;
    let installed = fs::canonicalize(env!("CARGO_BIN_EXE_multibotd")).unwrap();
    assert_ne!(turns[0][1], installed.to_str().unwrap());
    assert_eq!(
        turns[1],
        [
            "Run after the upgrade".to_string(),
            installed.to_str().unwrap().to_string()
        ]
    );
    assert!(!queue.exists());
    wait_stopped(&home).await;
}

#[tokio::test]
async fn stale_socket_recovers_and_overlong_socket_path_falls_back_to_direct_stdio() {
    let home = Home::new();
    fs::create_dir_all(home.0.join(".multibot")).unwrap();
    drop(std::os::unix::net::UnixListener::bind(home.0.join(".multibot/hub.sock")).unwrap());
    let mut client = Client::start(&home);
    let hello = client.hello().await;
    assert_ne!(
        hello["pid"].as_u64().unwrap(),
        client.child.id().unwrap() as u64
    );
    client.close().await;
    wait_stopped(&home).await;
    let nested = Home(home.0.join("x".repeat(100)));
    fs::create_dir_all(&nested.0).unwrap();
    let mut client = Client::start(&nested);
    let hello = client.hello().await;
    assert_eq!(
        hello["pid"].as_u64().unwrap(),
        client.child.id().unwrap() as u64
    );
    client.send(json!({"op":"ping","nonce":3})).await;
    client.input.take();
    assert_eq!(client.event("pong").await["nonce"], 3);
    client.close().await;
}

#[tokio::test]
async fn approvals_replay_on_another_device_and_resolve_for_every_device() {
    let home = Home::new();
    let fake = home.0.join(".local/bin/claude");
    fs::write(&fake, r#"#!/usr/bin/python3
import json, sys
json.loads(sys.stdin.readline())
print(json.dumps({'type':'control_request','request_id':'shared-approval','request':{'subtype':'can_use_tool','tool_name':'Bash','input':{'command':'echo safe'}}}), flush=True)
response = json.loads(sys.stdin.readline())
assert response['response']['response']['behavior'] == 'allow'
print('{"type":"result","subtype":"success"}', flush=True)
assert sys.stdin.read() == ''
"#).unwrap();
    fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
    let (mut a, mut b, mut late) = (
        Client::start(&home),
        Client::start(&home),
        Client::start(&home),
    );
    a.hello().await;
    b.hello().await;
    late.hello().await;
    b.send(json!({"op":"watch_directory"})).await;
    b.send(json!({"op":"ping","nonce":1})).await;
    b.event("pong").await;
    a.send(json!({"op":"spawn_session","agent":"claude","cwd":home.0}))
        .await;
    let session = a.event("session_spawned").await["session"].clone();
    let path = PathBuf::from(session["source_path"].as_str().unwrap());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "").unwrap();
    let watch = json!({"op":"watch_session","agent":"claude","session_id":session["id"],"source_path":path});
    a.send(watch.clone()).await;
    a.event("history").await;
    a.send(json!({"op":"send_prompt","agent":"claude","session_id":session["id"],"cwd":home.0,"text":"Confirm","options":{"permission":"ask"}})).await;
    let request = a.event("permission_request").await;
    assert_eq!(request["prompt"]["request_id"], "shared-approval");
    assert_eq!(
        b.event("permission_request").await["prompt"],
        request["prompt"]
    );
    // A already owns the shared file watcher. Opening it elsewhere must still replay approvals.
    late.send(watch).await;
    assert_eq!(
        late.event("permission_request").await["prompt"],
        request["prompt"]
    );
    b.send(json!({"op":"respond_permission","session_id":session["id"],"request_id":"shared-approval","decision":{"behavior":"allow_once"}})).await;
    for client in [&mut a, &mut b, &mut late] {
        assert_eq!(
            client.event("permission_resolved").await["request_id"],
            "shared-approval"
        );
    }
    a.close().await;
    b.close().await;
    late.close().await;
    wait_stopped(&home).await;
}

/// Runs one `sessions list --local --json` exactly the way an agent wakeup, a finished background
/// worker or a peer VPS does, with no Desktop client attached.
async fn sessions_list_local(home: &Home, idle_ms: &str) -> String {
    let output = sessions_cli(home, idle_ms, &["list", "--local", "--json"]).await;
    assert!(
        output.status.success(),
        "sessions list failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

async fn sessions_cli(home: &Home, idle_ms: &str, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(std::path::Path::new(env!("CARGO_BIN_EXE_multibotd")));
    command
        .arg("sessions")
        .args(args)
        .env("HOME", &home.0)
        .env("MULTIBOT_HUB_IDLE_MS", idle_ms)
        .env("MULTIBOT_AGY_ACP", "0")
        .env_remove("MULTIBOT_DISABLE_HUB")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("TMUX")
        .env("TMUX_TMPDIR", &home.0)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.0.join(".local/bin").display()),
        )
        .kill_on_drop(true);
    command.output().await.unwrap()
}

#[tokio::test]
async fn sessions_cli_auto_starts_hub_when_no_client_is_connected() {
    let home = Home::new();
    let hub_socket = home.0.join(".multibot/hub.sock");
    let sessions = home.0.join(".multibot/sessions");
    // Every laptop and phone is off: no hub, and therefore no session socket to wake.
    assert!(!hub_socket.exists());
    assert!(!sessions.exists());

    let first = sessions_list_local(&home, "1500").await;
    assert_eq!(first.trim(), "[]", "a host with no chat lists nothing");
    assert!(hub_socket.exists(), "the CLI must leave a live hub behind");
    assert!(
        fs::read_dir(&sessions)
            .unwrap()
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "sock")),
        "the started hub must publish its session socket"
    );
    wait_stopped(&home).await;

    // The hub retired while nothing was connected. The next wakeup must start a fresh one.
    assert!(!hub_socket.exists());
    let second = sessions_list_local(&home, "500").await;
    assert_eq!(second.trim(), "[]");
    assert!(hub_socket.exists(), "a second wakeup must auto-start a hub");
    // A short idle grace leaves no stray test hub behind.
    wait_stopped(&home).await;
}

/// Keeps the hub's background lane busy until dropped: a search reads a named pipe that stays
/// open and empty.
struct BlockedBackgroundLane {
    _pipe: fs::File,
}
impl BlockedBackgroundLane {
    async fn start(home: &Home, client: &mut Client) -> Self {
        use std::os::unix::fs::OpenOptionsExt;
        let path = home.0.join("slow.jsonl");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        client
            .send(json!({"op":"search_history","request_id":"slow","session_id":"slow","source_path":path,"agent":"claude","query":"needle"}))
            .await;
        // A non-blocking writer can open the pipe only once the search is reading it.
        let pipe = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(pipe) = fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&path)
                {
                    return pipe;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the slow search never started");
        Self { _pipe: pipe }
    }
}

async fn promptly<T>(what: &str, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_millis(500), work)
        .await
        .unwrap_or_else(|_| panic!("{what} waited for the blocked background lane"))
}

#[tokio::test]
async fn open_chat_stays_live_while_the_background_lane_is_blocked() {
    use std::io::Write;
    let home = Home::new();
    let chat = home.0.join(".claude/projects/p/chat.jsonl");
    fs::create_dir_all(chat.parent().unwrap()).unwrap();
    fs::write(
        &chat,
        "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"Question\"}}\n",
    )
    .unwrap();
    let (mut slow, mut reader) = (Client::start(&home), Client::start(&home));
    slow.hello().await;
    reader.hello().await;
    let blocked = BlockedBackgroundLane::start(&home, &mut slow).await;

    reader
        .send(json!({"op":"read_history","session_id":"chat","source_path":chat,"agent":"claude"}))
        .await;
    let page = promptly("read_history", reader.event("history")).await;
    assert_eq!(page["messages"][0]["text"], "Question");
    reader
        .send(json!({"op":"watch_session","session_id":"chat","source_path":chat,"agent":"claude"}))
        .await;
    promptly("watch_session", reader.event("history")).await;
    writeln!(
        fs::OpenOptions::new().append(true).open(&chat).unwrap(),
        "{{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{{\"content\":\"Live answer\"}}}}"
    )
    .unwrap();
    let append = promptly("live reply", reader.event("history_append")).await;
    assert_eq!(append["messages"][0]["text"], "Live answer");

    drop(blocked);
    assert_eq!(slow.event("search_results").await["request_id"], "slow");
    slow.close().await;
    reader.close().await;
    wait_stopped(&home).await;
}

#[tokio::test]
async fn a_draining_client_does_not_freeze_the_others() {
    let home = Home::new();
    let (mut leaving, mut staying) = (Client::start(&home), Client::start(&home));
    leaving.hello().await;
    staying.hello().await;
    let blocked = BlockedBackgroundLane::start(&home, &mut leaving).await;
    // Closing stdin makes the bridge ask the hub to drain, which must wait for the slow search.
    leaving.input.take();
    // The drain reaches the hub on its own connection, so keep asking until well after it landed.
    for nonce in 0..8 {
        staying.send(json!({"op":"ping","nonce":nonce})).await;
        let pong = promptly("ping", staying.event("pong")).await;
        assert_eq!(pong["nonce"], nonce);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        leaving.child.try_wait().unwrap().is_none(),
        "the client left before its search was answered"
    );

    drop(blocked);
    assert_eq!(leaving.event("search_results").await["request_id"], "slow");
    leaving.close().await;
    staying.close().await;
    wait_stopped(&home).await;
}

fn register(machine: &str) -> Value {
    json!({"op":"host_helper_register","machine":machine,"os":"windows","arch":"x86_64","daemon_version":"0.1.9"})
}

/// Runs `multibotd host-helper` and returns its exit success and the JSON it printed.
async fn host_helper(home: &Home, args: &[&str]) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .arg("host-helper")
        .args(args)
        .env("HOME", &home.0)
        .output()
        .await
        .unwrap();
    let json = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    (output.status.success(), json)
}

/// The hub handles one client's lines in order, so a pong proves the lines before it took effect.
async fn settle(client: &mut Client) {
    client.send(json!({"op":"ping","nonce":9})).await;
    client.event("pong").await;
}

#[tokio::test]
async fn a_host_helper_call_reaches_only_the_laptop_that_registered() {
    let home = Home::new();
    assert_eq!(host_helper(&home, &["machines"]).await, (true, json!([])));

    let (mut laptop, mut desktop) = (Client::start(&home), Client::start(&home));
    laptop.hello().await;
    desktop.hello().await;
    desktop.send(json!({"op":"watch_directory"})).await;
    let (ok, refused) = host_helper(&home, &["status"]).await;
    assert!(!ok);
    assert!(refused["error"].as_str().unwrap().contains("No laptop"));

    laptop.send(register("VALP1GEN7")).await;
    settle(&mut laptop).await;
    let (_, machines) = host_helper(&home, &["machines"]).await;
    assert_eq!(machines.as_array().unwrap().len(), 1);
    assert_eq!(machines[0]["machine"], "valp1gen7");
    assert_eq!(machines[0]["os"], "windows");
    assert!(machines[0]["connected_at_ms"].as_i64().unwrap() > 0);
    let socket = home.0.join(".multibot/host-helper.sock");
    assert_eq!(
        fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let shell = ["shell", "--machine", "valp1", "Get-Date"];
    let (answer, ()) = tokio::join!(host_helper(&home, &shell), async {
        let call = laptop.event("host_helper_call").await;
        assert_eq!(call["machine"], "valp1gen7");
        assert_eq!(call["command"], json!({"cmd":"shell","command":"Get-Date"}));
        laptop
            .send(json!({"op":"host_helper_reply","id":call["id"],"ok":true,"data":{"stdout":"now"}}))
            .await;
    });
    assert_eq!(
        answer,
        (true, json!({"ok":true,"data":{"stdout":"now"},"error":null}))
    );

    let (answer, ()) = tokio::join!(host_helper(&home, &["exec", r#"{"cmd":"status"}"#]), async {
        let call = laptop.event("host_helper_call").await;
        laptop
            .send(json!({"op":"host_helper_reply","id":call["id"],"ok":false,"error":"broken"}))
            .await;
    });
    assert_eq!(
        answer,
        (false, json!({"ok":false,"data":null,"error":"broken"}))
    );

    let (ok, unknown) = host_helper(&home, &["status", "--machine", "other"]).await;
    assert!(!ok);
    assert!(unknown["error"].as_str().unwrap().contains("valp1gen7"));

    desktop.send(json!({"op":"ping","nonce":1})).await;
    loop {
        let line = desktop.output.next_line().await.unwrap().unwrap();
        assert!(!line.contains("host_helper_call"), "{line}");
        if line.contains("\"pong\"") {
            break;
        }
    }
    laptop.close().await;
    desktop.close().await;
    wait_stopped(&home).await;
    assert!(!socket.exists());
}

/// Answers the next call of the server the way a laptop's bridge does.
async fn answer_call(laptop: &mut Client, command: Value, data: Value) {
    let call = laptop.event("host_helper_call").await;
    assert_eq!(call["command"], command);
    laptop
        .send(json!({"op":"host_helper_reply","id":call["id"],"ok":true,"data":data}))
        .await;
}

#[tokio::test]
async fn a_server_lists_and_messages_the_chats_of_a_connected_laptop() {
    let home = Home::new();
    let mut laptop = Client::start(&home);
    laptop.hello().await;
    laptop.send(register("VALP1GEN7")).await;
    settle(&mut laptop).await;
    fs::write(
        home.0.join(".multibot/peers.json"),
        json!({"self_name":"VPS Contabo","peers":[]}).to_string(),
    )
    .unwrap();
    let list = json!({"cmd":"sessions_list"});
    let chats = json!({"sessions":[{"id":"abc-123","agent":"claude","title":"Laptop chat",
        "cwd":"C:\\repo","source_path":"","updated_at_ms":1,"working":false}]});
    let message = json!({"cmd":"sessions_send","from":"VPS Contabo:sender","target":"abc-123",
        "text":"ping","depth":1});
    let sent = json!({"detail":"Delivered to abc-123"});

    let (listed, ()) = tokio::join!(
        sessions_cli(&home, "500", &["list", "--json"]),
        answer_call(&mut laptop, list.clone(), chats.clone())
    );
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], "valp1gen7:abc-123");

    // The listed id and a shortened machine name need no search. A title does.
    for (target, searches) in [
        ("valp1gen7:abc-123", false),
        ("VALP:abc-123", false),
        ("laptop chat", true),
    ] {
        let args = ["send", target, "ping", "--from", "sender"];
        let (output, ()) = tokio::join!(sessions_cli(&home, "500", &args), async {
            if searches {
                answer_call(&mut laptop, list.clone(), chats.clone()).await;
            }
            answer_call(&mut laptop, message.clone(), sent.clone()).await;
        });
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{target}: {error}");
        let detail = String::from_utf8_lossy(&output.stdout);
        assert_eq!(detail.trim(), "Delivered to abc-123");
    }

    let args = ["send", "otherlaptop:abc-123", "ping"];
    let (offline, ()) = tokio::join!(
        sessions_cli(&home, "500", &args),
        answer_call(&mut laptop, list, chats)
    );
    assert!(!offline.status.success());
    let error = String::from_utf8_lossy(&offline.stderr);
    assert!(
        error.contains("Laptop 'otherlaptop' is not connected to this server"),
        "{error}"
    );
    laptop.close().await;
    wait_stopped(&home).await;
}

#[tokio::test]
async fn a_reconnected_laptop_survives_the_end_of_its_old_connection() {
    let home = Home::new();
    let (mut old, mut new) = (Client::start(&home), Client::start(&home));
    for client in [&mut old, &mut new] {
        client.hello().await;
        client.send(register("laptop")).await;
        settle(client).await;
    }
    // `close` fails unless the hub releases a registered client promptly.
    old.close().await;
    let (_, machines) = host_helper(&home, &["machines"]).await;
    assert_eq!(machines.as_array().unwrap().len(), 1);

    let ((ok, answer), ()) = tokio::join!(host_helper(&home, &["status"]), async {
        new.event("host_helper_call").await;
        new.close().await;
    });
    assert!(!ok);
    assert!(answer["error"].as_str().unwrap().contains("disconnected"));
    wait_stopped(&home).await;
}

/// The next list of laptops, by name.
async fn machines(client: &mut Client) -> Vec<String> {
    let event = client.event("bridge_machines").await;
    event["machines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|machine| machine["machine"].as_str().unwrap().to_owned())
        .collect()
}

/// Starts `multibotd --bridge-stdio <machine>`, which speaks the protocol like any daemon.
fn bridge_stdio(home: &Home, machine: &str) -> Client {
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .args(["--bridge-stdio", machine])
        .env("HOME", &home.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    Client {
        input: child.stdin.take(),
        output: BufReader::new(child.stdout.take().unwrap()).lines(),
        child,
    }
}

/// The error of a `--bridge-stdio` that must not connect.
async fn bridge_refusal(home: &Home, machine: &str) -> String {
    let proxy = bridge_stdio(home, machine);
    let output = tokio::time::timeout(Duration::from_secs(5), proxy.child.wait_with_output())
        .await
        .expect("the proxy hangs")
        .unwrap();
    assert!(!output.status.success());
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test]
async fn a_client_opens_a_session_with_a_connected_laptop() {
    let home = Home::new();
    let error = bridge_refusal(&home, "valp1gen7").await;
    assert!(error.contains("No laptop is connected"), "{error}");

    let (mut phone, mut old, mut laptop) = (
        Client::start(&home),
        Client::start(&home),
        Client::start(&home),
    );
    phone
        .send(json!({"op":"hello","client_version":"0.1.0","bridge_machines":true}))
        .await;
    // The harness skips other events, so this also proves the order.
    phone.event("hello_ack").await;
    assert!(machines(&mut phone).await.is_empty());
    old.hello().await;
    laptop.hello().await;
    laptop.send(register("VALP1GEN7")).await;
    assert_eq!(machines(&mut phone).await, ["valp1gen7"]);

    let error = bridge_refusal(&home, "unknown").await;
    assert!(error.contains("unknown"), "{error}");

    let mut proxy = bridge_stdio(&home, "valp1gen7");
    let channel = laptop.event("bridge_stream_open").await["channel_id"].clone();
    let request = json!({"op":"list_sessions"});
    proxy.send(request.clone()).await;
    let data = laptop.event("bridge_stream_data").await;
    assert_eq!(data["channel_id"], channel);
    assert_eq!(data["line"], request.to_string());

    let data = |line: String| json!({"op":"bridge_stream_data","channel_id":channel,"line":line});
    let sessions = json!({"event":"sessions","sessions":[{"id":"abc","title":"bridge_stream_ \u{fc}"}]});
    laptop.send(data(sessions.to_string())).await;
    let line = proxy.output.next_line().await.unwrap().unwrap();
    assert_eq!(line, sessions.to_string());

    // A long answer that arrives in one go comes through whole and in order.
    let burst: String = (0..200)
        .map(|nonce| format!("{}\n", data(json!({"event":"pong","nonce":nonce}).to_string())))
        .collect();
    let input = laptop.input.as_mut().unwrap();
    input.write_all(burst.as_bytes()).await.unwrap();
    for nonce in 0..200 {
        assert_eq!(proxy.event("pong").await["nonce"], nonce);
    }

    // Streams do not get in the way of the host helper.
    let (_, listed) = host_helper(&home, &["machines"]).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    // The end of the client's input ends the stream on the laptop too.
    let mut second = bridge_stdio(&home, "valp");
    let other = laptop.event("bridge_stream_open").await["channel_id"].clone();
    assert_ne!(other, channel);
    second.input.take();
    assert_eq!(
        laptop.event("bridge_stream_close").await["channel_id"],
        other
    );
    second.close().await;

    // The laptop leaves while the client's input is still open.
    laptop.close().await;
    let status = tokio::time::timeout(Duration::from_secs(5), proxy.child.wait())
        .await
        .expect("the proxy outlived the laptop")
        .unwrap();
    assert!(status.success());
    assert!(machines(&mut phone).await.is_empty());

    old.send(json!({"op":"ping","nonce":1})).await;
    loop {
        let line = old.output.next_line().await.unwrap().unwrap();
        assert!(!line.contains("bridge_"), "{line}");
        if line.contains("\"pong\"") {
            break;
        }
    }
    phone.close().await;
    old.close().await;
    wait_stopped(&home).await;
}

/// Peak memory of `pid` since its start, in KiB.
#[cfg(target_os = "linux")]
fn peak_kib(pid: u64) -> u64 {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap();
    peak.trim().trim_end_matches(" kB").parse().unwrap()
}

/// Screenshots of the largest size, asked for at once, keep the hub in its budget.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn large_host_helper_replies_keep_the_hub_under_ten_megabytes() {
    let home = Home::new();
    let (mut a, mut b) = (Client::start(&home), Client::start(&home));
    let hub = a.hello().await["pid"].as_u64().unwrap();
    b.hello().await;
    let image = "A".repeat(multibot_proto::MAX_HOST_HELPER_REPLY_BYTES - 1024);
    let reply = |id: &Value| {
        json!({"op":"host_helper_reply","id":id,"ok":true,"data":{"data_base64":image}})
    };
    a.send(register("a")).await;
    settle(&mut a).await;
    b.send(register("b")).await;
    settle(&mut b).await;
    let idle = peak_kib(hub);

    let ((ok, _), ()) = tokio::join!(
        host_helper(&home, &["screenshot", "--machine", "a"]),
        async {
            let call = a.event("host_helper_call").await;
            a.send(json!({"op":"host_helper_reply","id":call["id"],"ok":true})).await;
        }
    );
    assert!(ok);
    let small = peak_kib(hub);

    let ((ok, _), ()) = tokio::join!(
        host_helper(&home, &["screenshot", "--machine", "a"]),
        async {
            let call = a.event("host_helper_call").await;
            a.send(reply(&call["id"])).await;
        }
    );
    assert!(ok);
    let one = peak_kib(hub);

    let (first, second, ()) = tokio::join!(
        host_helper(&home, &["screenshot", "--machine", "a"]),
        host_helper(&home, &["screenshot", "--machine", "b"]),
        async {
            // The hub lets them through one after the other, in either order.
            tokio::join!(
                async {
                    let call = a.event("host_helper_call").await;
                    a.send(reply(&call["id"])).await;
                },
                async {
                    let call = b.event("host_helper_call").await;
                    b.send(reply(&call["id"])).await;
                }
            );
        }
    );
    for (ok, answer) in [first, second] {
        assert!(ok);
        assert_eq!(answer["data"]["data_base64"], image);
    }
    let two = peak_kib(hub);
    assert!(
        two < 10 * 1024,
        "hub peak KiB: idle {idle}, small reply {small}, one large {one}, two large {two}"
    );
    a.close().await;
    b.close().await;
    wait_stopped(&home).await;
}
