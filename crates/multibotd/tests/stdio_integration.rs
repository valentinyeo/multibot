#![cfg(unix)]

use multibot_proto::{AgentKind, ClientRequest, ServerEvent, decode_line, encode_line};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

static INTEG_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = INTEG_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("multibotd-integ-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sha256_prefix_12(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5]
    )
}

#[tokio::test]
async fn multibotd_stdio_full_wire_roundtrip() {
    let bin = env!("CARGO_BIN_EXE_multibotd");
    let bin_bytes = fs::read(bin).unwrap();
    let expected_hash = sha256_prefix_12(&bin_bytes);

    let home = temp_home("wire");
    let workdir = home.join("repo");
    fs::create_dir_all(&workdir).unwrap();

    // Seed the legacy `multiprompt` server state this host keeps read-only: a chat named
    // `claude-s1` belongs to "Yeo UX", and a Codex chat whose transcript id only appears in
    // `agent-host` state must resolve through its tmux key too.
    let legacy = home.join(".local/state/multiprompt");
    fs::create_dir_all(legacy.join("agent-host")).unwrap();
    fs::write(
        legacy.join("chat-names.json"),
        concat!(
            r#"{"live-aaaaaaa":{"name":"Claude chat","sid":"claude-s1","workspace":"Yeo UX"},"#,
            r#""live-bbbbbbb":{"name":"Codex chat","sid":"provider-sid-not-on-disk","workspace":"HT Product"}}"#
        ),
    )
    .unwrap();
    fs::write(
        legacy.join("agent-host/deadbeef.config.json"),
        r#"{"provider":"codex","sid":"provider-sid-not-on-disk","tmux":"live-bbbbbbb"}"#,
    )
    .unwrap();
    fs::write(
        legacy.join("agent-host/deadbeef.state.json"),
        r#"{"sid":"provider-sid-not-on-disk","native_session":"codex-s1","tmux":"live-bbbbbbb"}"#,
    )
    .unwrap();

    // Seed Claude, Codex, and Antigravity fixtures inside isolated HOME
    let claude_dir = home.join(".claude/projects/-repo");
    fs::create_dir_all(&claude_dir).unwrap();
    let claude_path = claude_dir.join("claude-s1.jsonl");
    fs::write(
        &claude_path,
        concat!(
            r#"{"type":"user","uuid":"u1","cwd":"/repo","timestamp":"2026-11-26T10:00:00Z","message":{"content":"Inspect Cargo.toml"}}"#,
            "\n",
            r#"{"type":"assistant","uuid":"a1","timestamp":"2026-11-26T10:00:01Z","message":{"model":"claude-opus-4-6","content":[{"type":"text","text":"All dependencies look clean."}]}}"#,
            "\n"
        ),
    )
    .unwrap();

    let codex_dir = home.join(".codex/sessions/2026/11/26");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::write(
        codex_dir.join("rollout-2026-11-26-codex-s1.jsonl"),
        concat!(
            r#"{"type":"session_meta","payload":{"id":"codex-s1","cwd":"/repo"}}"#,
            "\n",
            r#"{"type":"event_msg","timestamp":"2026-11-26T10:00:02Z","payload":{"type":"agent_message","message":"Codex online"}}"#,
            "\n"
        ),
    )
    .unwrap();

    let agy_dir = home.join(".multibot/history");
    fs::create_dir_all(&agy_dir).unwrap();
    fs::write(
        agy_dir.join("0123456789abcdef0123456789abcdef.history.jsonl"),
        concat!(
            r#"{"type":"multibot_meta","session_id":"agy-s1","agent":"antigravity","cwd":"/repo","title":"Agy Session"}"#,
            "\n",
            r#"{"type":"multibot_history","row":{"id":"a1","role":"assistant","text":"Antigravity ready","timestamp_ms":1764180000000}}"#,
            "\n"
        ),
    )
    .unwrap();

    let mut child = Command::new(bin)
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout).lines();

    async fn send_req(stdin: &mut tokio::process::ChildStdin, req: &ClientRequest) {
        let line = encode_line(req).unwrap();
        stdin.write_all(line.as_bytes()).await.unwrap();
        stdin.flush().await.unwrap();
    }

    async fn next_ev(
        reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    ) -> ServerEvent {
        let line = tokio::time::timeout(Duration::from_secs(20), reader.next_line())
            .await
            .expect("timed out waiting for daemon event")
            .unwrap()
            .expect("daemon closed stdout unexpectedly");
        decode_line::<ServerEvent>(&line).unwrap()
    }

    // 1. Hello -> HelloAck with real 12-hex binary_hash
    send_req(
        &mut stdin,
        &ClientRequest::Hello {
            client_version: "0.1.0".into(),
            queue_snapshots: false,
            bridge_machines: false,
        },
    )
    .await;
    match next_ev(&mut reader).await {
        ServerEvent::HelloAck { binary_hash, .. } => {
            assert_eq!(binary_hash, expected_hash);
        }
        other => panic!("expected HelloAck, got {other:?}"),
    }

    // 2. Ping -> Pong
    send_req(&mut stdin, &ClientRequest::Ping { nonce: 77 }).await;
    match next_ev(&mut reader).await {
        ServerEvent::Pong { nonce, .. } => assert_eq!(nonce, 77),
        other => panic!("expected Pong, got {other:?}"),
    }

    // 3. ListSessions -> all 3 agents discovered with rich metadata, each carrying the
    //    workspace the legacy server recorded for that chat. This fixture's transcripts are
    //    not held open by a daemon or metadata record, so it asks for the full listing, the
    //    way the archive view will.
    send_req(
        &mut stdin,
        &ClientRequest::ListSessions {
            limit: Some(20),
            include_archived: Some(true),
        },
    )
    .await;
    match next_ev(&mut reader).await {
        ServerEvent::Sessions { sessions } => {
            assert_eq!(sessions.len(), 3);
            let claude = sessions
                .iter()
                .find(|s| s.agent == AgentKind::Claude)
                .unwrap();
            assert_eq!(claude.model.as_deref(), Some("Opus 4.6"));
            assert_eq!(claude.last_assistant_id.as_deref(), Some("a1"));
            assert_eq!(claude.workspace.as_deref(), Some("Yeo UX"));
            let codex = sessions
                .iter()
                .find(|s| s.agent == AgentKind::Codex)
                .unwrap();
            assert_eq!(codex.workspace.as_deref(), Some("HT Product"));
            // A chat with no recorded workspace stays unresolvable instead of being guessed.
            let agy = sessions
                .iter()
                .find(|s| s.agent == AgentKind::Antigravity)
                .unwrap();
            assert_eq!(agy.workspace, None);
        }
        other => panic!("expected Sessions, got {other:?}"),
    }

    // 4. ReadHistory -> bounded offsets & probe_sha256
    send_req(
        &mut stdin,
        &ClientRequest::ReadHistory {
            session_id: "claude-s1".into(),
            source_path: claude_path.to_string_lossy().into(),
            agent: AgentKind::Claude,
            tail: None,
            before_offset: None,
            max_bytes: Some(4096),
            known_probe: None,
        },
    )
    .await;
    match next_ev(&mut reader).await {
        ServerEvent::History {
            messages,
            oldest_offset,
            latest_offset,
            probe_sha256,
            ..
        } => {
            assert_eq!(messages.len(), 2);
            assert_eq!(oldest_offset, Some(0));
            assert!(latest_offset.unwrap() > 0);
            assert_eq!(probe_sha256.as_deref().map(str::len), Some(64));
        }
        other => panic!("expected History, got {other:?}"),
    }

    // 5. WatchSession + live append -> HistoryAppend
    send_req(
        &mut stdin,
        &ClientRequest::WatchSession {
            session_id: "claude-s1".into(),
            source_path: claude_path.to_string_lossy().into(),
            agent: AgentKind::Claude,
            skip_initial_history: false,
        },
    )
    .await;
    let _initial = next_ev(&mut reader).await;

    let mut f = OpenOptions::new().append(true).open(&claude_path).unwrap();
    writeln!(
        f,
        r#"{{"type":"assistant","uuid":"a2","message":{{"content":"Live inotify message"}}}}"#
    )
    .unwrap();
    f.flush().unwrap();

    // The reply comes first; its sidebar summary follows from the background lane.
    let mut saw_append = false;
    loop {
        match next_ev(&mut reader).await {
            ServerEvent::HistoryAppend { messages, .. } => {
                assert_eq!(messages[0].text, "Live inotify message");
                saw_append = true;
            }
            ServerEvent::SessionUpdated { session } => {
                assert!(saw_append, "summary arrived before the reply");
                assert_eq!(session.id, "claude-s1");
                break;
            }
            other => panic!("unexpected event during live watch: {other:?}"),
        }
    }

    send_req(
        &mut stdin,
        &ClientRequest::UnwatchSession { session_id: None },
    )
    .await;

    // 6. SearchHistory
    send_req(
        &mut stdin,
        &ClientRequest::SearchHistory {
            request_id: "sreq-1".into(),
            session_id: "claude-s1".into(),
            source_path: claude_path.to_string_lossy().into(),
            agent: AgentKind::Claude,
            query: "inotify".into(),
        },
    )
    .await;
    loop {
        match next_ev(&mut reader).await {
            ServerEvent::SessionUpdated { .. } => continue,
            ServerEvent::SearchResults {
                request_id, hits, ..
            } => {
                assert_eq!(request_id, "sreq-1");
                assert_eq!(hits.len(), 1);
                assert!(hits[0].snippet.contains("inotify"));
                break;
            }
            other => panic!("expected SearchResults, got {other:?}"),
        }
    }

    // 7. ListCommands
    send_req(
        &mut stdin,
        &ClientRequest::ListCommands {
            agent: AgentKind::Claude,
            cwd: Some(workdir.to_string_lossy().into()),
        },
    )
    .await;
    loop {
        match next_ev(&mut reader).await {
            ServerEvent::SessionUpdated { .. } => continue,
            ServerEvent::Commands { agent, items, .. } => {
                assert_eq!(agent, AgentKind::Claude);
                assert!(items.iter().any(|i| i.name == "compact"));
                break;
            }
            other => panic!("expected Commands, got {other:?}"),
        }
    }

    // 8. RenameSession, ArchiveSession, UnarchiveSession
    send_req(
        &mut stdin,
        &ClientRequest::RenameSession {
            session_id: "claude-s1".into(),
            agent: AgentKind::Claude,
            source_path: claude_path.to_string_lossy().into(),
            title: "Renamed Integration Session".into(),
        },
    )
    .await;
    loop {
        match next_ev(&mut reader).await {
            ServerEvent::SessionUpdated { session }
                if session.title == "Renamed Integration Session" =>
            {
                break;
            }
            ServerEvent::SessionUpdated { .. } => continue,
            other => panic!("expected SessionUpdated, got {other:?}"),
        }
    }

    send_req(
        &mut stdin,
        &ClientRequest::ArchiveSession {
            session_id: "claude-s1".into(),
            agent: AgentKind::Claude,
            source_path: claude_path.to_string_lossy().into(),
            kill_process: false,
        },
    )
    .await;
    loop {
        match next_ev(&mut reader).await {
            ServerEvent::SessionUpdated { .. } => continue,
            ServerEvent::SessionArchived {
                session_id,
                archived,
            } => {
                assert_eq!(session_id, "claude-s1");
                assert!(archived);
                break;
            }
            other => panic!("expected SessionArchived(true), got {other:?}"),
        }
    }
    assert!(
        claude_path.is_file(),
        "ArchiveSession must NEVER delete .jsonl"
    );

    send_req(
        &mut stdin,
        &ClientRequest::UnarchiveSession {
            session_id: "claude-s1".into(),
        },
    )
    .await;
    loop {
        match next_ev(&mut reader).await {
            ServerEvent::SessionUpdated { .. } => continue,
            ServerEvent::SessionArchived { archived, .. } => {
                assert!(!archived);
                break;
            }
            other => panic!("expected SessionArchived(false), got {other:?}"),
        }
    }

    // 9. SpawnSession (Antigravity) & InterruptSession (unowned)
    send_req(
        &mut stdin,
        &ClientRequest::SpawnSession {
            agent: AgentKind::Antigravity,
            cwd: workdir.to_string_lossy().into(),
            title: Some("Spawned Agy".into()),
            initial_prompt: None,
            options: None,
        },
    )
    .await;
    match next_ev(&mut reader).await {
        ServerEvent::SessionSpawned { session } => {
            assert_eq!(session.title, "Spawned Agy");
            assert!(PathBuf::from(&session.source_path).is_file());
        }
        other => panic!("expected SessionSpawned, got {other:?}"),
    }

    send_req(
        &mut stdin,
        &ClientRequest::InterruptSession {
            session_id: "claude-s1".into(),
            agent: AgentKind::Claude,
        },
    )
    .await;
    match next_ev(&mut reader).await {
        ServerEvent::SessionInterrupted { ok, .. } => assert!(!ok),
        other => panic!("expected SessionInterrupted, got {other:?}"),
    }

    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .expect("multibotd did not exit cleanly on stdin EOF")
        .unwrap();
    assert!(status.success());

    let _ = fs::remove_dir_all(&home);
}

#[cfg(target_os = "linux")]
fn read_proc_vm_hwm_kib(pid: u32) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kib);
        }
    }
    None
}

fn rss_budget_multibotd_bin() -> String {
    std::env::var("MULTIBOTD_RSS_BIN")
        .ok()
        .filter(|path| !path.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_multibotd").to_string())
}

#[tokio::test]
async fn multibotd_stdio_huge_base64_and_20mib_non_base64_stay_under_10mb_vmhwm() {
    let bin = rss_budget_multibotd_bin();
    let home = temp_home("b64-and-20mib-hwm");
    let claude_dir = home.join(".claude/projects/-b64-hwm");
    fs::create_dir_all(&claude_dir).unwrap();

    // 1. Seed a 1.5 MiB base64 image transcript (superset of T2-DMN-06)
    let b64_path = claude_dir.join("claude-b64-1_5m.jsonl");
    {
        let mut f = fs::File::create(&b64_path).unwrap();
        writeln!(
            f,
            r#"{{"type":"user","uuid":"u-b64-1","timestamp":"2026-11-26T10:00:00Z","message":{{"content":"Capture screenshot"}}}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","uuid":"a-b64-1","timestamp":"2026-11-26T10:00:01Z","message":{{"content":[{{"type":"tool_use","id":"tu_img_1","name":"Bash","input":{{"description":"Capture PNG"}}}}]}}}}"#
        )
        .unwrap();
        write!(
            f,
            r#"{{"type":"user","uuid":"u-b64-res","timestamp":"2026-11-26T10:00:02Z","message":{{"content":[{{"type":"tool_result","tool_use_id":"tu_img_1","content":"data:image/png;base64,"#
        )
        .unwrap();
        let a_chunk = "A".repeat(64 * 1024);
        for _ in 0..24 {
            f.write_all(a_chunk.as_bytes()).unwrap();
        }
        writeln!(f, r#"=="}}]}}}}"#).unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","uuid":"a-b64-2","timestamp":"2026-11-26T10:00:03Z","message":{{"content":[{{"type":"text","text":"Captured."}}]}}}}"#
        )
        .unwrap();
        f.flush().unwrap();
    }
    let b64_size = fs::metadata(&b64_path).unwrap().len();

    // 2. Seed a 20 MiB non-base64 transcript sandwiched between searchable neighbor lines
    let giant_path = claude_dir.join("claude-giant-20m.jsonl");
    {
        let mut f = fs::File::create(&giant_path).unwrap();
        writeln!(
            f,
            r#"{{"type":"user","uuid":"u-pre","timestamp":"2026-11-26T10:00:00Z","message":{{"content":"NEEDLE_BEFORE_20M"}}}}"#
        )
        .unwrap();
        write!(
            f,
            r#"{{"type":"assistant","uuid":"a-20m","timestamp":"2026-11-26T10:00:01Z","message":{{"content":""#
        )
        .unwrap();
        let x_chunk = "x ".repeat(32 * 1024);
        for _ in 0..320 {
            f.write_all(x_chunk.as_bytes()).unwrap();
        }
        writeln!(f, r#""}}}}"#).unwrap();
        writeln!(
            f,
            r#"{{"type":"assistant","uuid":"a-post","timestamp":"2026-11-26T10:00:02Z","message":{{"content":"NEEDLE_AFTER_20M"}}}}"#
        )
        .unwrap();
        f.flush().unwrap();
    }

    let mut child = Command::new(bin)
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    #[cfg(target_os = "linux")]
    let child_pid = child.id().expect("child pid");
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout).lines();

    async fn send_req(stdin: &mut tokio::process::ChildStdin, req: &ClientRequest) {
        let line = encode_line(req).unwrap();
        stdin.write_all(line.as_bytes()).await.unwrap();
        stdin.flush().await.unwrap();
    }

    async fn next_raw_and_ev(
        reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    ) -> (String, ServerEvent) {
        let line = tokio::time::timeout(Duration::from_secs(20), reader.next_line())
            .await
            .expect("timed out waiting for daemon event")
            .unwrap()
            .expect("daemon closed stdout unexpectedly");
        let ev = decode_line::<ServerEvent>(&line).unwrap();
        (line, ev)
    }

    // 1. ReadHistory on 1.5 MiB base64 transcript
    send_req(
        &mut stdin,
        &ClientRequest::ReadHistory {
            session_id: "claude-b64-1_5m".into(),
            source_path: b64_path.to_string_lossy().into(),
            agent: AgentKind::Claude,
            tail: None,
            before_offset: None,
            max_bytes: Some(2 * 1024 * 1024),
            known_probe: None,
        },
    )
    .await;
    let (raw_hist, ev_hist) = next_raw_and_ev(&mut reader).await;
    assert!(raw_hist.len() < 40 * 1024, "wire event exceeded 40 KiB");
    assert!(raw_hist.contains("[image omitted]"));
    assert!(!raw_hist.contains(&"A".repeat(256)));
    match ev_hist {
        ServerEvent::History {
            messages,
            oldest_offset,
            latest_offset,
            has_more,
            probe_sha256,
            ..
        } => {
            let ids: Vec<&str> = messages.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(ids, vec!["u-b64-1", "a-b64-1", "a-b64-2"]);
            assert_eq!(oldest_offset, Some(0));
            assert_eq!(latest_offset, Some(b64_size));
            assert!(!has_more);
            assert_eq!(probe_sha256.as_deref().map(str::len), Some(64));
        }
        other => panic!("expected History, got {other:?}"),
    }

    // 2. WatchSession + live append of a 400 KiB Anthropic structured base64 image line
    send_req(
        &mut stdin,
        &ClientRequest::WatchSession {
            session_id: "claude-b64-1_5m".into(),
            source_path: b64_path.to_string_lossy().into(),
            agent: AgentKind::Claude,
            skip_initial_history: false,
        },
    )
    .await;
    let (_, init_ev) = next_raw_and_ev(&mut reader).await;
    assert!(matches!(init_ev, ServerEvent::History { .. }));

    {
        let mut f = OpenOptions::new().append(true).open(&b64_path).unwrap();
        write!(
            f,
            r#"{{"type":"user","uuid":"u-live-400k","message":{{"content":[{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":""#
        )
        .unwrap();
        let b_chunk = "B".repeat(64 * 1024);
        for _ in 0..7 {
            f.write_all(b_chunk.as_bytes()).unwrap();
        }
        writeln!(f, r#""}}}}]}}}}"#).unwrap();
        f.flush().unwrap();
    }

    let mut saw_live_b64 = false;
    loop {
        let (raw_ev, ev) = next_raw_and_ev(&mut reader).await;
        match ev {
            ServerEvent::HistoryAppend { messages, .. } => {
                assert!(!raw_ev.contains(&"B".repeat(256)));
                if messages
                    .iter()
                    .any(|m| m.id == "u-live-400k" && m.text.contains("[image omitted]"))
                {
                    saw_live_b64 = true;
                }
            }
            // The sidebar summary follows the reply from the background lane.
            ServerEvent::SessionUpdated { .. } => break,
            other => panic!("unexpected event during live watch: {other:?}"),
        }
    }
    assert!(
        saw_live_b64,
        "live 400 KiB Anthropic base64 append must arrive"
    );
    send_req(
        &mut stdin,
        &ClientRequest::UnwatchSession { session_id: None },
    )
    .await;

    // 3. ListSessions + full ReadHistory pagination + SearchHistory on 20 MiB non-base64 transcript
    send_req(
        &mut stdin,
        &ClientRequest::ListSessions {
            limit: Some(20),
            include_archived: Some(true),
        },
    )
    .await;
    loop {
        let (_, ev) = next_raw_and_ev(&mut reader).await;
        match ev {
            ServerEvent::SessionUpdated { .. } => continue,
            ServerEvent::Sessions { sessions } => {
                assert_eq!(sessions.len(), 2);
                break;
            }
            other => panic!("expected Sessions, got {other:?}"),
        }
    }

    let mut before: Option<u64> = None;
    let mut giant_ids = Vec::new();
    for _ in 0..6 {
        send_req(
            &mut stdin,
            &ClientRequest::ReadHistory {
                session_id: "claude-giant-20m".into(),
                source_path: giant_path.to_string_lossy().into(),
                agent: AgentKind::Claude,
                tail: None,
                before_offset: before,
                max_bytes: None,
                known_probe: None,
            },
        )
        .await;
        let (_, ev) = next_raw_and_ev(&mut reader).await;
        match ev {
            ServerEvent::History {
                messages,
                oldest_offset,
                has_more,
                ..
            } => {
                let mut page_ids: Vec<String> = messages.into_iter().map(|m| m.id).collect();
                page_ids.extend(giant_ids);
                giant_ids = page_ids;
                if !has_more {
                    assert_eq!(oldest_offset, Some(0));
                    break;
                }
                before = oldest_offset;
            }
            other => panic!("expected History for 20 MiB pagination, got {other:?}"),
        }
    }
    assert_eq!(giant_ids, vec!["u-pre", "a-post"]);

    send_req(
        &mut stdin,
        &ClientRequest::SearchHistory {
            request_id: "sr-20m".into(),
            session_id: "claude-giant-20m".into(),
            source_path: giant_path.to_string_lossy().into(),
            agent: AgentKind::Claude,
            query: "NEEDLE_".into(),
        },
    )
    .await;
    match next_raw_and_ev(&mut reader).await.1 {
        ServerEvent::SearchResults {
            request_id, hits, ..
        } => {
            assert_eq!(request_id, "sr-20m");
            assert_eq!(hits.len(), 2);
        }
        other => panic!("expected SearchResults, got {other:?}"),
    }

    // 4. Verify isolated daemon VmHWM stays strictly < 10 MB (10,240 KiB)
    #[cfg(target_os = "linux")]
    {
        let vm_hwm_kib = read_proc_vm_hwm_kib(child_pid).expect("read /proc/<pid>/status VmHWM");
        eprintln!("multibotd VmHWM after history/watch/search: {vm_hwm_kib} KiB");
        assert!(
            vm_hwm_kib < 10 * 1024,
            "multibotd VmHWM exceeded 10 MB budget: {vm_hwm_kib} KiB ({:.2} MiB)",
            vm_hwm_kib as f64 / 1024.0
        );
    }

    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .expect("multibotd did not exit cleanly on stdin EOF")
        .unwrap();
    assert!(status.success());

    let _ = fs::remove_dir_all(&home);
}

#[tokio::test]
async fn shell_sessions_spawn_open_refresh_and_disappear_without_transcripts() {
    assert!(
        std::process::Command::new("tmux")
            .arg("-V")
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success()),
        "tmux is required for the live shell lifecycle test"
    );
    struct IsolatedTmux(PathBuf);
    impl Drop for IsolatedTmux {
        fn drop(&mut self) {
            let _ = std::process::Command::new("tmux")
                .args(["kill-server"])
                .env("TMUX_TMPDIR", &self.0)
                .env_remove("TMUX")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let home = temp_home("shell");
    let _server = IsolatedTmux(home.clone());
    let path = std::env::var_os("PATH").unwrap();
    let tmux = std::env::split_paths(&path)
        .map(|dir| dir.join("tmux"))
        .find(|path| path.is_file())
        .unwrap()
        .canonicalize()
        .unwrap();
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    // Force early control-client EOFs beyond the startup retry budget with a live server.
    fs::write(
        bin.join("tmux"),
        r#"#!/bin/sh
if [ "$1" = "-C" ]; then
    "$MULTIBOT_TEST_TMUX" list-sessions >/dev/null 2>&1 || exit 1
    attempts=0
    read -r attempts < "$HOME/attach-attempts" 2>/dev/null || :
    attempts=$((attempts + 1))
    echo "$attempts" > "$HOME/attach-attempts"
    if [ "$attempts" -le 6 ]; then exit 1; fi
    touch "$HOME/attach-ready"
fi
exec "$MULTIBOT_TEST_TMUX" "$@"
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(bin.join("tmux"), fs::Permissions::from_mode(0o755)).unwrap();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .env("PATH", path)
        .env("MULTIBOT_TEST_TMUX", tmux)
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .env_remove("MULTIPROMPT_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    input
        .write_all(
            encode_line(&ClientRequest::WatchDirectory)
                .unwrap()
                .as_bytes(),
        )
        .await
        .unwrap();
    input
        .write_all(
            encode_line(&ClientRequest::SpawnSession {
                agent: AgentKind::Shell,
                cwd: home.to_string_lossy().into(),
                title: Some("Native shell".into()),
                initial_prompt: None,
                options: None,
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    let session = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let line = output.next_line().await.unwrap().unwrap();
            match decode_line::<ServerEvent>(&line).unwrap() {
                ServerEvent::SessionSpawned { session } => break session,
                ServerEvent::Error { code, message } => panic!("{code}: {message}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(session.agent, AgentKind::Shell);
    assert_eq!(session.title, "Native shell");
    assert!(session.id.starts_with("term-"));
    assert_eq!(session.source_path, format!("tmux:{}", session.id));
    let environment = Command::new("tmux")
        .args(["show-environment", "-t", &session.id])
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .output()
        .await
        .unwrap();
    assert!(environment.status.success());
    let environment = String::from_utf8(environment.stdout).unwrap();
    assert!(environment.contains(&format!("MULTIBOT_SESSION_ID={}", session.id)));
    assert!(environment.contains(&format!("MULTIBOT_BIN={}", env!("CARGO_BIN_EXE_multibotd"))));
    input
        .write_all(
            encode_line(&ClientRequest::ReadHistory {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent: AgentKind::Shell,
                tail: None,
                before_offset: None,
                max_bytes: None,
                known_probe: None,
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    input
        .write_all(
            encode_line(&ClientRequest::WatchSession {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent: AgentKind::Shell,
                skip_initial_history: false,
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut histories = 0;
        let mut listed = false;
        while histories < 2 || !listed {
            match decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap() {
                ServerEvent::History {
                    session_id,
                    messages,
                    ..
                } => {
                    assert_eq!(session_id, session.id);
                    assert!(messages.is_empty());
                    histories += 1;
                }
                ServerEvent::Sessions { sessions } => {
                    listed |= sessions.iter().any(|s| s.id == session.id);
                }
                ServerEvent::Error { code, message } => panic!("{code}: {message}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !home.join("attach-ready").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "shell watcher did not recover from early control-client EOFs; attempts: {:?}",
            fs::read_to_string(home.join("attach-attempts"))
        )
    });
    // The wrapper marker precedes exec; wait until the control client has actually
    // attached before creating a newer shell it could otherwise attach to instead.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ServerEvent::Sessions { sessions } =
                decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap()
                && sessions
                    .iter()
                    .any(|shell| shell.id == session.id && shell.shell_attached == Some(true))
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    // Create a second shell without asking Multibot to refresh.
    assert!(
        Command::new("tmux")
            .args(["new-session", "-d", "-s", "external-shell", "-c"])
            .arg(&home)
            .env("TMUX_TMPDIR", &home)
            .env_remove("TMUX")
            .status()
            .await
            .unwrap()
            .success()
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ServerEvent::Sessions { sessions } =
                decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap()
                && sessions.iter().any(|s| s.id == "external-shell")
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    input
        .write_all(
            encode_line(&ClientRequest::ArchiveSession {
                session_id: "external-shell".into(),
                agent: AgentKind::Shell,
                source_path: "tmux:external-shell".into(),
                kill_process: false,
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ServerEvent::SessionArchived {
                session_id,
                archived: true,
            } = decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap()
                && session_id == "external-shell"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    input
        .write_all(
            encode_line(&ClientRequest::ListSessions {
                limit: Some(20),
                include_archived: Some(true),
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ServerEvent::Sessions { sessions } =
                decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap()
                && sessions.iter().any(|shell| {
                    shell.id == "external-shell"
                        && shell.archived
                        && shell.shell_attached == Some(false)
                })
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        Command::new("tmux")
            .args(["kill-session", "-t", "=external-shell"])
            .env("TMUX_TMPDIR", &home)
            .env_remove("TMUX")
            .status()
            .await
            .unwrap()
            .success()
    );
    // Archiving already hid this shell from live inventory, so killing it need
    // not emit another change event. Request the current inventory explicitly.
    input
        .write_all(
            encode_line(&ClientRequest::ListSessions {
                limit: Some(20),
                include_archived: Some(false),
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ServerEvent::Sessions { sessions } =
                decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap()
                && !sessions.iter().any(|s| s.id == "external-shell")
                && sessions.iter().any(|s| s.id == session.id)
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    // Dissolving must kill the real remote shell, not merely hide its metadata.
    input
        .write_all(
            encode_line(&ClientRequest::ArchiveSession {
                session_id: session.id.clone(),
                agent: AgentKind::Shell,
                source_path: session.source_path.clone(),
                kill_process: true,
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap() {
                ServerEvent::SessionArchived {
                    session_id,
                    archived: true,
                } if session_id == session.id => break,
                ServerEvent::Error { code, message } => panic!("{code}: {message}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(
        !Command::new("tmux")
            .args(["has-session", "-t", &format!("={}", session.id)])
            .env("TMUX_TMPDIR", &home)
            .env_remove("TMUX")
            .stderr(Stdio::null())
            .status()
            .await
            .unwrap()
            .success(),
        "ArchiveSession must terminate the live tmux shell"
    );
    input
        .write_all(
            encode_line(&ClientRequest::ListSessions {
                limit: Some(20),
                include_archived: Some(true),
            })
            .unwrap()
            .as_bytes(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ServerEvent::Sessions { sessions } =
                decode_line::<ServerEvent>(&output.next_line().await.unwrap().unwrap()).unwrap()
                && sessions
                    .iter()
                    .any(|s| s.id == session.id && s.archived && s.archive_kill_process)
            {
                assert!(
                    sessions
                        .iter()
                        .filter(|s| s.agent == AgentKind::Shell)
                        .all(|s| s.archived)
                );
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn pi_cursor_active_discovery_history_live_updates_stay_under_10mb() {
    use serde_json::json;
    let home = temp_home("pi-cursor");
    let tmux_home = home.join("tmux");
    fs::create_dir_all(&tmux_home).unwrap();
    let pi = home.join(".pi/agent/sessions/--repo--/date_pi-session.jsonl");
    let cursor =
        home.join(".cursor/projects/repo/agent-transcripts/cursor-session/cursor-session.jsonl");
    for (path, agent) in [(&pi, AgentKind::Pi), (&cursor, AgentKind::Cursor)] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::File::create(path).unwrap();
        if agent == AgentKind::Pi {
            writeln!(
                file,
                "{}",
                json!({"type":"session","id":"pi-session","cwd":"/repo"})
            )
            .unwrap();
        }
        for i in 0..12 {
            let message = json!({"role":"assistant","content":format!("reply {i}")});
            let row = if agent == AgentKind::Pi {
                json!({"type":"message","id":format!("m{i}"),"message":message})
            } else {
                json!({"role":"assistant","message":message})
            };
            writeln!(file, "{row}").unwrap();
        }
        for i in 0..2 {
            let message =
                json!({"role":"assistant","content":"A bounded prose segment. ".repeat(9000)});
            let row = if agent == AgentKind::Pi {
                json!({"type":"message","id":format!("large-{i}"),"message":message})
            } else {
                json!({"role":"assistant","message":message})
            };
            writeln!(file, "{row}").unwrap();
        }
        let message = json!({"role":"user","content":[{"type":"text","text":"screenshot"},{"type":"image","source":{"type":"base64","data":"A".repeat(1500 * 1024)}}]});
        let row = if agent == AgentKind::Pi {
            json!({"type":"message","id":"image","message":message})
        } else {
            json!({"role":"user","message":message})
        };
        writeln!(file, "{row}").unwrap();
        for i in 0..600 {
            let dead = if agent == AgentKind::Cursor {
                path.parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join(format!("dead-{i}/dead-{i}.jsonl"))
            } else {
                path.with_file_name(format!("dead-{i}.jsonl"))
            };
            fs::create_dir_all(dead.parent().unwrap()).unwrap();
            fs::write(dead, "not a transcript\n").unwrap();
        }
    }
    let legacy = home.join(".local/state/multiprompt");
    fs::create_dir_all(legacy.join("agent-host")).unwrap();
    let names = r#"{"live-pi":{"name":"Pi Work","sid":"pi-session","workspace":"Coding"},"live-cursor":{"name":"Cursor Work","sid":"cursor-session","workspace":"Coding"}}"#;
    fs::write(legacy.join("chat-names.json"), names).unwrap();
    for sid in ["pi-session", "cursor-session"] {
        fs::write(
            legacy.join(format!("agent-host/{sid}.state.json")),
            format!("{{\"sid\":\"{sid}\",\"pid\":{}}}", std::process::id()),
        )
        .unwrap();
    }
    let bin = rss_budget_multibotd_bin();
    let mut child = Command::new(&bin)
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .env("TMUX_TMPDIR", &tmux_home)
        .env_remove("TMUX")
        .env("MULTIPROMPT_STATE_DIR", &legacy)
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("PI_CODING_AGENT_SESSION_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();
    async fn send(stdin: &mut tokio::process::ChildStdin, request: ClientRequest) {
        stdin
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
        stdin.flush().await.unwrap();
    }
    async fn next(
        reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    ) -> ServerEvent {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(10), reader.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(!line.contains(&"A".repeat(256)));
            let event = decode_line(&line).unwrap();
            if !matches!(event, ServerEvent::SessionUpdated { .. }) {
                return event;
            }
        }
    }
    send(
        &mut stdin,
        ClientRequest::Hello {
            client_version: "test".into(),
            queue_snapshots: false,
            bridge_machines: false,
        },
    )
    .await;
    assert!(matches!(
        next(&mut reader).await,
        ServerEvent::HelloAck { .. }
    ));
    send(
        &mut stdin,
        ClientRequest::ListSessions {
            limit: Some(20),
            include_archived: None,
        },
    )
    .await;
    let ServerEvent::Sessions { sessions } = next(&mut reader).await else {
        panic!("expected sessions")
    };
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert!(
        sessions
            .iter()
            .any(|s| s.agent == AgentKind::Pi && s.title == "Pi Work")
    );
    assert!(
        sessions
            .iter()
            .any(|s| s.agent == AgentKind::Cursor && s.title == "Cursor Work")
    );
    assert!(
        sessions
            .iter()
            .all(|s| s.workspace.as_deref() == Some("Coding"))
    );
    for (path, agent, sid) in [
        (&pi, AgentKind::Pi, "pi-session"),
        (&cursor, AgentKind::Cursor, "cursor-session"),
    ] {
        send(
            &mut stdin,
            ClientRequest::ReadHistory {
                session_id: sid.into(),
                source_path: path.to_string_lossy().into(),
                agent,
                tail: Some(3),
                before_offset: None,
                max_bytes: None,
                known_probe: None,
            },
        )
        .await;
        let event = next(&mut reader).await;
        let ServerEvent::History {
            messages,
            oldest_offset,
            has_more,
            ..
        } = event
        else {
            panic!("expected history, got {event:?}")
        };
        assert!(has_more);
        assert!(messages.iter().any(|m| m.text.contains("[image omitted]")));
        let ids: Vec<_> = messages.iter().map(|m| m.id.clone()).collect();
        send(
            &mut stdin,
            ClientRequest::ReadHistory {
                session_id: sid.into(),
                source_path: path.to_string_lossy().into(),
                agent,
                tail: Some(3),
                before_offset: oldest_offset,
                max_bytes: None,
                known_probe: None,
            },
        )
        .await;
        let ServerEvent::History { messages, .. } = next(&mut reader).await else {
            panic!("expected older history")
        };
        assert!(!messages.is_empty());
        assert!(messages.iter().all(|m| !ids.contains(&m.id)));
        send(
            &mut stdin,
            ClientRequest::WatchSession {
                session_id: sid.into(),
                source_path: path.to_string_lossy().into(),
                agent,
                skip_initial_history: false,
            },
        )
        .await;
        assert!(matches!(
            next(&mut reader).await,
            ServerEvent::History { .. }
        ));
        let row = if agent == AgentKind::Pi {
            json!({"type":"message","id":"live","message":{"role":"assistant","content":"live reply"}})
        } else {
            json!({"role":"assistant","message":{"content":"live reply"}})
        };
        writeln!(OpenOptions::new().append(true).open(path).unwrap(), "{row}").unwrap();
        let ServerEvent::HistoryAppend { messages, .. } = next(&mut reader).await else {
            panic!("expected append")
        };
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "live reply");
        send(
            &mut stdin,
            ClientRequest::UnwatchSession { session_id: None },
        )
        .await;
    }
    #[cfg(target_os = "linux")]
    {
        let peak = read_proc_vm_hwm_kib(pid).unwrap();
        eprintln!("Pi + Cursor discovery/history/live peak RSS: {peak} KiB");
        assert!(
            peak < 10 * 1024,
            "Pi + Cursor peak RSS exceeds budget: {peak} KiB"
        );
    }
    assert_eq!(
        fs::read_to_string(legacy.join("chat-names.json")).unwrap(),
        names
    );
    drop(stdin);
    assert!(
        tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn new_sessions_read_empty_history_and_antigravity_streams_first_prompt() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("new-session");
    let bin_dir = home.join(".local/bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let agy = bin_dir.join("agy");
    fs::write(&agy, r##"#!/bin/sh
[ "$*" = '--input-format stream-json --output-format stream-json --dangerously-skip-permissions --print=' ] || exit 41
printf '%s\n' "$PWD" > agy-cwd
printf '{"event":"init","conversation_id":"c5328de3-1234-4567-890a-123456789abc"}\n'
while IFS= read -r frame; do
    printf '%s\n' "$frame" >> agy-input
    printf '{"event":"step_update","step_update":{"step_type":"agent_response","step_index":1,"state":"DONE","text_delta":"First reply"}}\n'
    printf '{"event":"result","result":{"status":"SUCCESS"}}\n'
done
"##).unwrap();
    fs::set_permissions(&agy, fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .env(
            "PATH",
            format!("{}:/usr/local/bin:/usr/bin:/bin", bin_dir.display()),
        )
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .env_remove("MULTIPROMPT_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    async fn send(input: &mut tokio::process::ChildStdin, req: ClientRequest) {
        input
            .write_all(encode_line(&req).unwrap().as_bytes())
            .await
            .unwrap();
        input.flush().await.unwrap();
    }
    async fn next(
        output: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    ) -> ServerEvent {
        let line = tokio::time::timeout(Duration::from_secs(10), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        decode_line(&line).unwrap()
    }
    for agent in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::Cursor,
        AgentKind::Antigravity,
    ] {
        send(
            &mut input,
            ClientRequest::SpawnSession {
                agent,
                cwd: home.to_string_lossy().into(),
                title: Some("Empty chat".into()),
                initial_prompt: None,
                options: None,
            },
        )
        .await;
        let ServerEvent::SessionSpawned { session } = next(&mut output).await else {
            panic!("expected new {agent:?} session")
        };
        send(
            &mut input,
            ClientRequest::ReadHistory {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent,
                tail: None,
                before_offset: None,
                max_bytes: None,
                known_probe: None,
            },
        )
        .await;
        match next(&mut output).await {
            ServerEvent::History {
                session_id,
                messages,
                has_more,
                ..
            } => {
                assert_eq!(session_id, session.id);
                assert!(messages.is_empty());
                assert!(!has_more);
            }
            other => panic!("new {agent:?} must have empty history, got {other:?}"),
        }
        // Even a hosted transcript can be absent before its first write.
        send(
            &mut input,
            ClientRequest::ReadHistory {
                session_id: session.id.clone(),
                source_path: home.join("not-written.jsonl").to_string_lossy().into(),
                agent,
                tail: None,
                before_offset: None,
                max_bytes: None,
                known_probe: None,
            },
        )
        .await;
        assert!(matches!(next(&mut output).await, ServerEvent::History {
            session_id, messages, oldest_offset: Some(0), latest_offset: Some(0),
            file_size: Some(0), has_more: false, ..
        } if session_id == session.id && messages.is_empty()));
        if agent != AgentKind::Antigravity {
            continue;
        }
        send(
            &mut input,
            ClientRequest::WatchSession {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent,
                skip_initial_history: false,
            },
        )
        .await;
        assert!(
            matches!(next(&mut output).await, ServerEvent::History { messages, .. } if messages.is_empty())
        );
        send(
            &mut input,
            ClientRequest::SendPrompt {
                client_request_id: None,
                session_id: session.id.clone(),
                agent,
                cwd: session.cwd.clone(),
                text: "Hello new AGY".into(),
                options: None,
            },
        )
        .await;
        let mut accepted = false;
        let mut user = false;
        let mut reply = false;
        while !accepted || !user || !reply {
            match next(&mut output).await {
                ServerEvent::SendAccepted { session_id, .. } => {
                    assert_eq!(session_id, session.id);
                    accepted = true;
                }
                ServerEvent::HistoryAppend { messages, .. }
                | ServerEvent::History { messages, .. } => {
                    user |= messages.iter().any(|m| m.text == "Hello new AGY");
                    reply |= messages.iter().any(|m| m.text == "First reply");
                }
                ServerEvent::Error { code, message } => panic!("{code}: {message}"),
                _ => {}
            }
        }
        assert_eq!(
            fs::read_to_string(home.join("agy-cwd")).unwrap().trim(),
            home.to_str().unwrap()
        );
        let wire: serde_json::Value =
            serde_json::from_str(fs::read_to_string(home.join("agy-input")).unwrap().trim())
                .unwrap();
        assert_eq!(wire["message"]["content"], "Hello new AGY");
        send(
            &mut input,
            ClientRequest::ArchiveSession {
                session_id: session.id,
                agent,
                source_path: session.source_path,
                kill_process: true,
            },
        )
        .await;
        loop {
            match next(&mut output).await {
                ServerEvent::SessionArchived { archived: true, .. } => break,
                ServerEvent::Error { code, message } => panic!("{code}: {message}"),
                _ => {}
            }
        }
    }
    // Errors other than NotFound must remain visible.
    send(
        &mut input,
        ClientRequest::ReadHistory {
            session_id: "bad-history".into(),
            source_path: home.to_string_lossy().into(),
            agent: AgentKind::Claude,
            tail: None,
            before_offset: None,
            max_bytes: None,
            known_probe: None,
        },
    )
    .await;
    let error = loop {
        match next(&mut output).await {
            // The archived chat's last sidebar summary may still be on its way.
            ServerEvent::SessionUpdated { .. } => continue,
            event => break event,
        }
    };
    assert!(matches!(error, ServerEvent::Error { code, .. } if code == "read_history_failed"));
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let _ = fs::remove_dir_all(home);
}

#[tokio::test]
async fn fork_session_lists_both_chats_and_reports_refusals() {
    use multibot_proto::{HandoverContext, HandoverTurn, MessageRole};
    let home = temp_home("fork");
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("MULTIPROMPT_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    async fn ask(
        input: &mut tokio::process::ChildStdin,
        output: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
        request: ClientRequest,
    ) -> ServerEvent {
        input
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
        input.flush().await.unwrap();
        loop {
            let line = tokio::time::timeout(Duration::from_secs(10), output.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match decode_line::<ServerEvent>(&line).unwrap() {
                event @ (ServerEvent::SessionSpawned { .. }
                | ServerEvent::SessionForked { .. }
                | ServerEvent::Sessions { .. }
                | ServerEvent::Error { .. }) => return event,
                _ => continue,
            }
        }
    }
    let context = |chars: usize| HandoverContext {
        turns: vec![HandoverTurn {
            role: MessageRole::Assistant,
            text: "x".repeat(chars),
        }],
    };
    let ServerEvent::SessionSpawned { session: source } = ask(&mut input, &mut output, ClientRequest::SpawnSession {
        agent: AgentKind::Claude,
        cwd: home.to_string_lossy().into(),
        title: Some("Main chat".into()),
        initial_prompt: None,
        options: None,
    })
    .await
    else {
        panic!("expected the source chat")
    };
    let ServerEvent::SessionForked { source_id, session } = ask(&mut input, &mut output, ClientRequest::ForkSession {
        session: source.clone(),
        context: context(10),
        title: None,
        options: None,
    })
    .await
    else {
        panic!("expected the forked chat")
    };
    assert_eq!(source_id, source.id);
    assert_ne!(session.id, source.id);
    assert_eq!(session.title, "Main chat (fork)");

    let ServerEvent::Sessions { sessions } = ask(&mut input, &mut output, ClientRequest::ListSessions {
        limit: Some(50),
        include_archived: None,
    })
    .await
    else {
        panic!("expected the session list")
    };
    for (id, title) in [
        (&source.id, "Main chat"),
        (&session.id, "Main chat (fork)"),
    ] {
        let listed = sessions.iter().find(|s| s.id == *id).unwrap();
        assert_eq!(listed.title, title);
        assert!(!listed.archived);
    }

    let shell = multibot_proto::SessionSummary {
        agent: AgentKind::Shell,
        ..source.clone()
    };
    for (session, context, expected) in [
        (shell, context(10), "Shell sessions cannot be forked"),
        (source, context(16_001), "handover context exceeds limit"),
    ] {
        let reply = ask(&mut input, &mut output, ClientRequest::ForkSession {
            session,
            context,
            title: None,
            options: None,
        })
        .await;
        assert!(
            matches!(&reply, ServerEvent::Error { code, message }
                if code == "fork_session_failed" && message == expected),
            "{reply:?}"
        );
    }
    drop(input);
    child.wait().await.unwrap();
    let _ = fs::remove_dir_all(home);
}

#[tokio::test]
async fn browser_cli_roundtrip_through_connected_daemon() {
    use multibot_proto::{BrowserCommand, BrowserResponse};
    use serde_json::json;
    let home = temp_home("browser");
    let bin = env!("CARGO_BIN_EXE_multibotd");
    let mut daemon = Command::new(bin)
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = daemon.id().unwrap();
    let mut input = daemon.stdin.take().unwrap();
    let mut output = BufReader::new(daemon.stdout.take().unwrap()).lines();
    for request in [
        ClientRequest::BrowserBind {
            session_id: "session-a".into(),
            binding_id: "window-a".into(),
        },
        ClientRequest::BrowserBind {
            session_id: "session-b".into(),
            binding_id: "window-b".into(),
        },
        ClientRequest::Ping { nonce: 99 },
    ] {
        input
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
    }
    let line = tokio::time::timeout(Duration::from_secs(5), output.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        decode_line::<ServerEvent>(&line).unwrap(),
        ServerEvent::Pong { nonce: 99, .. }
    ));
    for (args, expected, value) in [
        (
            vec!["navigate", "https://example.com"],
            BrowserCommand::Navigate {
                url: "https://example.com".into(),
            },
            json!({"frameId":"a"}),
        ),
        (
            vec!["eval", "1 + 1"],
            BrowserCommand::Eval {
                expression: "1 + 1".into(),
            },
            json!(2),
        ),
        (vec!["text"], BrowserCommand::ReadText, json!("Page A")),
        (
            vec!["screenshot"],
            BrowserCommand::Screenshot,
            json!({"data":"iVBORw0KGgo="}),
        ),
    ] {
        let mut cli = Command::new(bin)
            .args(["browser", "--session", "session-a"])
            .args(args)
            .env("MULTIBOT_DISABLE_HUB", "1")
            .env("HOME", &home)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(5), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ServerEvent::BrowserCommand {
            request_id,
            session_id,
            binding_id,
            command,
        } = decode_line::<ServerEvent>(&line).unwrap()
        else {
            panic!("unexpected event")
        };
        assert_eq!(session_id, "session-a");
        assert_eq!(binding_id, "window-a");
        assert_eq!(command, expected);
        let response = BrowserResponse::Value { value };
        let request = ClientRequest::BrowserResult {
            request_id,
            binding_id,
            response: response.clone(),
        };
        input
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
        let stdout = cli.stdout.take().unwrap();
        let mut lines = BufReader::new(stdout).lines();
        let result = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(decode_line::<BrowserResponse>(&result).unwrap(), response);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), cli.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
    let rejected = Command::new(bin)
        .args(["browser", "--session", "not-bound", "tabs"])
        .env("MULTIBOT_DISABLE_HUB", "1")
        // Nothing listens on port 1, so the VPS Computer Chrome fallback is unreachable too.
        .env("MULTIBOT_COMPUTER_CDP_URL", "http://127.0.0.1:1")
        .env("HOME", &home)
        .output()
        .await
        .unwrap();
    assert!(!rejected.status.success());
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), daemon.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert!(
        !home
            .join(format!(".multibot/browser-control/{pid}.sock"))
            .exists()
    );
    fs::remove_dir_all(home).unwrap();
}

struct FeatureDaemon {
    child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl FeatureDaemon {
    async fn start(home: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
            .arg("--stdio")
            .env("MULTIBOT_DISABLE_HUB", "1")
            .env("HOME", home)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", home.join(".local/bin").display()),
            )
            .env("TMUX_TMPDIR", home)
            .env_remove("TMUX")
            .env_remove("MULTIPROMPT_STATE_DIR")
            .env_remove("XDG_STATE_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut daemon = Self {
            child,
            input,
            output,
        };
        daemon.send(ClientRequest::Ping { nonce: 90 }).await;
        assert!(matches!(
            daemon.next().await,
            ServerEvent::Pong { nonce: 90, .. }
        ));
        daemon
    }
    async fn send(&mut self, request: ClientRequest) {
        self.input
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
    }
    async fn next(&mut self) -> ServerEvent {
        let line = tokio::time::timeout(Duration::from_secs(8), self.output.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("daemon EOF");
        decode_line(&line).unwrap()
    }
    async fn reply(&mut self) -> ServerEvent {
        loop {
            let event = self.next().await;
            if matches!(
                event,
                ServerEvent::SessionUpdated { .. } | ServerEvent::PromptStatus { .. }
            ) || matches!(&event, ServerEvent::HistoryAppend { messages, latest_offset:None, .. } if messages.is_empty())
            {
                continue;
            }
            return event;
        }
    }
    async fn stop(mut self) {
        drop(self.input);
        assert!(
            tokio::time::timeout(Duration::from_secs(8), self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

async fn wait_for_feature_receipt(path: &std::path::Path, expected: &str) {
    use notify::Watcher;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !matches!(event.kind, notify::EventKind::Access(_))
        {
            let _ = tx.send(());
        }
    })
    .unwrap();
    watcher
        .watch(path.parent().unwrap(), notify::RecursiveMode::NonRecursive)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(path)
            .unwrap_or_default()
            .contains(expected)
        {
            rx.recv().await.unwrap();
        }
    })
    .await
    .expect("fake agent did not persist delivery");
}

#[tokio::test]
async fn antigravity_native_history_survives_daemon_restart_and_native_watch() {
    use serde_json::json;
    let home = temp_home("agy-native-restart");
    let cid = "4d5d5535-249c-4f10-90d9-7ec49c2eeb53";
    let mirror = home.join(".multibot/history/hosted.history.jsonl");
    let native = home
        .join(".gemini/antigravity-cli/brain")
        .join(cid)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    fs::create_dir_all(native.parent().unwrap()).unwrap();
    fs::write(&mirror, format!("{}\n{}\n", json!({"type":"multibot_meta","session_id":"hosted","conversation_id":cid,"cwd":"/repo"}), json!({"type":"multibot_history","row":{"id":"mirror","role":"assistant","text":"Old reply"}}))).unwrap();
    fs::write(home.join(".multibot/metadata.json"), json!({"sessions":{"hosted":{"agent":"antigravity","title":"Postbox","source_path":mirror,"native_session_id":cid}}}).to_string()).unwrap();
    fs::write(
        &native,
        "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"Old reply\"}\n",
    )
    .unwrap();
    let mut daemon = FeatureDaemon::start(&home).await;
    daemon
        .send(ClientRequest::ReadHistory {
            session_id: "hosted".into(),
            source_path: mirror.to_string_lossy().into(),
            agent: AgentKind::Antigravity,
            tail: None,
            before_offset: None,
            max_bytes: None,
            known_probe: None,
        })
        .await;
    assert!(
        matches!(daemon.reply().await, ServerEvent::History { messages, .. } if messages.len() == 1)
    );
    daemon.child.kill().await.unwrap();
    drop(daemon);
    writeln!(
        OpenOptions::new().append(true).open(&native).unwrap(),
        "{}",
        json!({"type":"PLANNER_RESPONSE","content":"Saved during restart"})
    )
    .unwrap();
    let mut daemon = FeatureDaemon::start(&home).await;
    daemon
        .send(ClientRequest::ListSessions {
            limit: Some(50),
            include_archived: None,
        })
        .await;
    let ServerEvent::Sessions { sessions } = daemon.reply().await else {
        panic!("expected sessions");
    };
    let hosted: Vec<_> = sessions
        .iter()
        .filter(|s| s.agent == AgentKind::Antigravity)
        .collect();
    assert_eq!(
        hosted.len(),
        1,
        "native conversation and hosted session must not duplicate"
    );
    assert_eq!(hosted[0].id, "hosted");
    assert_eq!(hosted[0].title, "Postbox");
    assert_eq!(hosted[0].source_path, native.to_string_lossy());
    assert_eq!(
        hosted[0].last_assistant_preview.as_deref(),
        Some("Saved during restart")
    );
    daemon
        .send(ClientRequest::WatchSession {
            session_id: "hosted".into(),
            source_path: mirror.to_string_lossy().into(),
            agent: AgentKind::Antigravity,
            skip_initial_history: false,
        })
        .await;
    let ServerEvent::History { messages, .. } = daemon.reply().await else {
        panic!("expected native snapshot");
    };
    assert_eq!(
        messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
        vec!["Old reply", "Saved during restart"]
    );
    writeln!(
        OpenOptions::new().append(true).open(&native).unwrap(),
        "{}",
        json!({"type":"PLANNER_RESPONSE","content":"Live native reply"})
    )
    .unwrap();
    assert!(
        matches!(daemon.reply().await, ServerEvent::HistoryAppend { session_id, messages, .. } if session_id == "hosted" && messages.len() == 1 && messages[0].text == "Live native reply")
    );
    daemon.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn sessions_cli_lists_routes_names_ids_shells_and_stops_agent_ping_pong() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("cross-session");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    for (name, script) in [
        (
            "claude",
            "#!/bin/sh\nIFS= read -r frame\nprintf '%s\\n' \"$MULTIBOT_SESSION_ID\" \"$frame\" >> \"$HOME/delivered\"\n",
        ),
        (
            "tmux",
            "#!/bin/sh\nif [ \"$1\" = list-sessions ]; then printf 'shell\\t1\\tbash\\t/repo\\t1\\tTerminal\\n'; else printf '%s\\n' \"$@\" >> \"$HOME/shell-delivered\"; fi\n",
        ),
    ] {
        let path = bins.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::create_dir_all(home.join(".multibot")).unwrap();
    let mut metadata = serde_json::Map::new();
    for (id, title) in [
        ("sender", "Sender"),
        ("target", "Target"),
        ("dup-a", "Same"),
        ("dup-b", "Same"),
    ] {
        let path = home
            .join(".claude/projects/repo")
            .join(format!("{id}.jsonl"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{}\n", json!({"type":"user","uuid":"u","sessionId":id,"cwd":"/repo","message":{"content":"Hello"}}))).unwrap();
        metadata.insert(
            id.into(),
            json!({"agent":"claude","title":title,"source_path":path,"cwd":home}),
        );
    }
    fs::write(
        home.join(".multibot/metadata.json"),
        json!({"sessions":metadata}).to_string(),
    )
    .unwrap();
    let mut daemon = FeatureDaemon::start(&home).await;
    let cli = |args: Vec<String>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_multibotd"));
        command
            .arg("sessions")
            .args(args)
            .env("MULTIBOT_DISABLE_HUB", "1")
            .env("HOME", &home)
            .kill_on_drop(true);
        command
    };
    let list = cli(vec!["list".into(), "--json".into()])
        .output()
        .await
        .unwrap();
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    let list: Vec<multibot_proto::SessionSummary> = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list.len(), 5);
    assert!(list.iter().any(|s| s.id == "target"
        && s.title == "Target"
        && s.cwd.as_ref() == Some(&home.to_string_lossy().to_string())));
    let sent = cli(vec![
        "send".into(),
        "Target".into(),
        "Hello by name".into(),
        "--from".into(),
        "sender".into(),
    ])
    .output()
    .await
    .unwrap();
    assert!(
        sent.status.success(),
        "{}",
        String::from_utf8_lossy(&sent.stderr)
    );
    // Desktop and Android send this only when a human clicks Send, so every one is a fresh
    // user turn at depth 1: a chat already sitting at depth 4 still delivers.
    for (from, target) in [
        ("target", "sender"),
        ("sender", "target"),
        ("target", "sender"),
        ("sender", "target"),
    ] {
        daemon
            .send(ClientRequest::SendCrossSession {
                from_session_id: from.into(),
                target_session_id: target.into(),
                text: "Fresh reply text".into(),
            })
            .await;
        let event = daemon.reply().await;
        assert!(matches!(event, ServerEvent::SendAccepted { .. }), "{event:?}");
    }
    for name in ["Same", "missing"] {
        let result = cli(vec!["send".into(), name.into(), "No delivery".into()])
            .output()
            .await
            .unwrap();
        assert!(!result.status.success());
        if name == "Same" {
            assert!(String::from_utf8_lossy(&result.stderr).contains("Ambiguous"));
        }
    }
    let result = cli(vec![
        "send".into(),
        "shell".into(),
        "Literal $text; no shell expansion".into(),
    ])
    .output()
    .await
    .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let shell = fs::read_to_string(home.join("shell-delivered")).unwrap();
    assert!(shell.contains("-l\n--\n[Message from CLI]: Literal $text; no shell expansion"));
    for attempt in 1..=5 {
        let result = cli(vec![
            "send".into(),
            "dup-a".into(),
            "Repeated external sender".into(),
            "--from".into(),
            "external-terminal".into(),
        ])
        .output()
        .await
        .unwrap();
        assert_eq!(result.status.success(), attempt <= 4);
        if attempt == 5 {
            assert!(String::from_utf8_lossy(&result.stderr).contains("depth"));
        }
    }
    daemon
        .send(ClientRequest::SendPrompt {
            client_request_id: None,
            session_id: "sender".into(),
            agent: AgentKind::Claude,
            cwd: Some(home.to_string_lossy().into()),
            text: "New user turn".into(),
            options: None,
        })
        .await;
    assert!(matches!(
        daemon.reply().await,
        ServerEvent::SendAccepted { .. }
    ));
    let sent = cli(vec![
        "send".into(),
        "target".into(),
        "Hello by ID".into(),
        "--from".into(),
        "sender".into(),
    ])
    .output()
    .await
    .unwrap();
    assert!(
        sent.status.success(),
        "{}",
        String::from_utf8_lossy(&sent.stderr)
    );
    // An acknowledgement alone is insufficient: wait for the fake agent's durable receipt.
    daemon.send(ClientRequest::Ping { nonce: 91 }).await;
    assert!(matches!(
        daemon.reply().await,
        ServerEvent::Pong { nonce: 91, .. }
    ));
    wait_for_feature_receipt(
        &home.join("delivered"),
        "[Message from Sender (sender)]: Hello by ID",
    )
    .await;
    let delivered = fs::read_to_string(home.join("delivered")).unwrap();
    assert!(delivered.contains("[Message from Sender (sender)]: Hello by name"));
    assert!(delivered.contains("Multibot cross-session depth 4/4"));
    assert!(!delivered.contains("No delivery"));
    if let Some(peak) = read_proc_vm_hwm_kib(daemon.child.id().unwrap()) {
        assert!(peak < 10 * 1024, "daemon peak {peak} KiB exceeds 10 MiB");
    }
    daemon.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn sessions_cli_routes_to_the_owning_daemon_and_preserves_cross_daemon_depth() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("cross-daemon");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    let agy = bins.join("agy");
    // The first turn stays open until the test releases it, like a real `agy` that is still
    // working: a prompt sent meanwhile must queue, not vanish into unread stdin.
    fs::write(
        &agy,
        r#"#!/bin/sh
printf '{"event":"init","conversation_id":"%s"}\n' "$MULTIBOT_SESSION_ID"
first=1
while IFS= read -r frame; do
    printf '%s\n' "$frame" >> "$HOME/receipt-$MULTIBOT_SESSION_ID"
    if [ "$first" = 1 ]; then
        first=0
        while [ ! -f "$HOME/release-$MULTIBOT_SESSION_ID" ]; do sleep 0.02; done
    fi
    printf '{"event":"result","result":{"status":"SUCCESS"}}\n'
done
"#,
    )
    .unwrap();
    fs::set_permissions(agy, fs::Permissions::from_mode(0o700)).unwrap();
    let mut first = FeatureDaemon::start(&home).await;
    first
        .send(ClientRequest::SpawnSession {
            agent: AgentKind::Antigravity,
            cwd: home.to_string_lossy().into(),
            title: Some("First".into()),
            initial_prompt: Some("Start first".into()),
            options: None,
        })
        .await;
    let ServerEvent::SessionSpawned { session: a } = first.reply().await else {
        panic!("first spawn");
    };
    wait_for_feature_receipt(&home.join(format!("receipt-{}", a.id)), "Start first").await;
    let mut second = FeatureDaemon::start(&home).await;
    second
        .send(ClientRequest::SpawnSession {
            agent: AgentKind::Antigravity,
            cwd: home.to_string_lossy().into(),
            title: Some("Second".into()),
            initial_prompt: Some("Start second".into()),
            options: None,
        })
        .await;
    let ServerEvent::SessionSpawned { session: b } = second.reply().await else {
        panic!("second spawn");
    };
    wait_for_feature_receipt(&home.join(format!("receipt-{}", b.id)), "Start second").await;
    let list = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .args(["sessions", "list", "--json"])
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .output()
        .await
        .unwrap();
    assert!(list.status.success());
    let list: Vec<multibot_proto::SessionSummary> = serde_json::from_slice(&list.stdout).unwrap();
    assert!(list.iter().find(|s| s.id == a.id).unwrap().working);
    assert!(list.iter().find(|s| s.id == b.id).unwrap().working);
    for (from, target, succeeds) in [
        (&a.id, &b.id, true),
        (&b.id, &a.id, true),
        (&a.id, &b.id, true),
        (&b.id, &a.id, true),
        (&a.id, &b.id, false),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_multibotd"))
            .args(["sessions", "send", target, "New cross-daemon information"])
            .env("MULTIBOT_DISABLE_HUB", "1")
            .env("HOME", &home)
            .env("MULTIBOT_SESSION_ID", from)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert_eq!(
            result.status.success(),
            succeeds,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        if !succeeds {
            assert!(String::from_utf8_lossy(&result.stderr).contains("depth"));
        }
    }
    // Both hosts still hold their first turn open, so the cross-daemon sends above queued.
    // Ending the turn must flush each queue into the same live process.
    for session in [&a, &b] {
        fs::write(home.join(format!("release-{}", session.id)), "").unwrap();
    }
    wait_for_feature_receipt(&home.join(format!("receipt-{}", a.id)), "depth 4/4").await;
    wait_for_feature_receipt(&home.join(format!("receipt-{}", b.id)), "depth 3/4").await;
    // Each persistent process must receive the message, not a new process in another daemon.
    assert_eq!(
        fs::read_to_string(home.join(format!("receipt-{}", a.id)))
            .unwrap()
            .lines()
            .count(),
        3
    );
    assert_eq!(
        fs::read_to_string(home.join(format!("receipt-{}", b.id)))
            .unwrap()
            .lines()
            .count(),
        3
    );
    first.stop().await;
    second.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn repo_favicon_discovery_streams_bytes_only_on_demand_and_reports_missing() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let home = temp_home("repo-favicon-wire");
    let repo = home.join("repo");
    let cwd = repo.join("src/app");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();
    fs::create_dir(repo.join("public")).unwrap();
    let icon = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"/>";
    fs::write(repo.join("public/favicon.svg"), icon).unwrap();
    let expected_hash = format!("{:x}", Sha256::digest(icon));
    let transcripts = home.join(".claude/projects/-repo");
    fs::create_dir_all(&transcripts).unwrap();
    fs::write(
        transcripts.join("favicon-session.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "type":"user", "uuid":"u1", "cwd":cwd, "message":{"content":"favicon"}
            })
        ),
    )
    .unwrap();
    let cwd = cwd.to_string_lossy().into_owned();
    let missing = home.join("missing").to_string_lossy().into_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .arg("--stdio")
        .env("MULTIBOT_HUB_IDLE_MS", "500")
        .env("HOME", &home)
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in [
        ClientRequest::ListSessions {
            limit: Some(10),
            include_archived: Some(true),
        },
        ClientRequest::GetRepoFavicon { cwd: cwd.clone() },
        ClientRequest::GetRepoFavicon {
            cwd: missing.clone(),
        },
    ] {
        input
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
    }
    input.shutdown().await.unwrap();
    drop(input);
    let output = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    let events: Vec<ServerEvent> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| decode_line(line).unwrap())
        .collect();
    assert_eq!(events.len(), 3);
    let sessions = events
        .iter()
        .find_map(|event| match event {
            ServerEvent::Sessions { sessions } => Some(sessions),
            _ => None,
        })
        .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions[0].repo_favicon_hash.as_deref(),
        Some(expected_hash.as_str())
    );
    let list = serde_json::to_string(sessions).unwrap();
    assert!(!list.contains("data_base64"));
    assert!(events.iter().any(|event| matches!(event,
        ServerEvent::RepoFavicon { cwd: path, hash: Some(hash), ext: Some(ext), data_base64: Some(data) }
        if path == &cwd && hash == &expected_hash && ext == "svg" && STANDARD.decode(data).unwrap() == icon)));
    assert!(events.iter().any(|event| matches!(event,
        ServerEvent::RepoFavicon { cwd: path, hash: None, ext: None, data_base64: None } if path == &missing)));
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn crash_report_wire_acknowledges_only_persisted_reports() {
    let home = temp_home("crash-wire");
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let requests = [
        ClientRequest::ReportCrash {
            report_id: "../escape".into(),
            payload_json: "{}".into(),
        },
        ClientRequest::ReportCrash {
            report_id: "oversized".into(),
            payload_json: " ".repeat(65537),
        },
        ClientRequest::ReportCrash {
            report_id: "crash-wire-1".into(),
            payload_json: "{\"kind\":\"panic\"}".into(),
        },
    ];
    for req in requests {
        input
            .write_all(encode_line(&req).unwrap().as_bytes())
            .await
            .unwrap();
    }
    input.shutdown().await.unwrap();
    drop(input);
    let output = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    let events: Vec<ServerEvent> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| decode_line(line).unwrap())
        .collect();
    assert_eq!(
        events
            .iter()
            .filter(
                |e| matches!(e, ServerEvent::Error { code, .. } if code == "crash_report_failed")
            )
            .count(),
        2
    );
    assert_eq!(events.iter().filter(|e| matches!(e, ServerEvent::CrashRecorded { report_id } if report_id == "crash-wire-1")).count(), 1);
    assert_eq!(
        fs::read_to_string(home.join(".multibot/crashes/crash-wire-1.json")).unwrap(),
        "{\"kind\":\"panic\"}"
    );
    assert!(!home.join(".multibot/crashes/oversized.json").exists());
    assert!(!home.join(".multibot/escape.json").exists());
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn cross_session_all_harness_pairs_resolve_aliases_and_inherit_cli_env() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("cross-harness-matrix");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    for name in ["claude", "codex", "agy", "pi", "cursor-agent"] {
        let bin = bins.join(name);
        fs::write(
            &bin,
            r#"#!/bin/sh
receipt="$HOME/receipt-$MULTIBOT_SESSION_ID"
printf 'BIN %s\n' "$MULTIBOT_BIN" >> "$receipt"
case "$0" in
  */claude)
    IFS= read -r frame
    printf '%s\n' "$frame" >> "$receipt"
    printf '{"type":"result","subtype":"success"}\n' ;;
  */agy)
    while IFS= read -r frame; do
      printf '%s\n' "$frame" >> "$receipt"
      printf '{"event":"result","result":{"status":"SUCCESS"}}\n'
    done ;;
  *) printf '%s\n' "$@" >> "$receipt" ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut daemon = FeatureDaemon::start(&home).await;
    let mut sessions = Vec::new();
    for agent in [
        AgentKind::Antigravity,
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        daemon
            .send(ClientRequest::SpawnSession {
                agent,
                cwd: home.to_string_lossy().into(),
                title: Some(format!("{} Helper", agent.label())),
                initial_prompt: None,
                options: None,
            })
            .await;
        let ServerEvent::SessionSpawned { session } = daemon.reply().await else {
            panic!("spawn failed");
        };
        sessions.push(session);
    }
    let metadata_path = home.join(".multibot/metadata.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
    for (index, session) in sessions.iter().enumerate() {
        metadata["sessions"][&session.id]["native_session_id"] =
            serde_json::json!(format!("00000000-0000-4000-8000-{index:012}"));
    }
    fs::write(&metadata_path, metadata.to_string()).unwrap();
    for (source_index, source) in sessions.iter().enumerate() {
        for (target_index, target) in sessions.iter().enumerate() {
            if source.id == target.id {
                continue;
            }
            // A genuine user turn starts a fresh chain, as on the desktop.
            daemon
                .send(ClientRequest::SendPrompt {
                    client_request_id: None,
                    session_id: source.id.clone(),
                    agent: source.agent,
                    cwd: source.cwd.clone(),
                    text: format!("Reset {source_index}-{target_index}"),
                    options: None,
                })
                .await;
            assert!(matches!(
                daemon.reply().await,
                ServerEvent::SendAccepted { .. }
            ));
            let lookup = match source_index % 3 {
                0 => target.id.clone(),
                1 => format!("00000000-0000-4000-8000-{target_index:012}"),
                _ => target.title.to_ascii_lowercase(),
            };
            let text = format!("Pair {source_index}-{target_index}");
            let result = Command::new(env!("CARGO_BIN_EXE_multibotd"))
                .args(["sessions", "send", &lookup, &text])
                .env("MULTIBOT_DISABLE_HUB", "1")
                .env("HOME", &home)
                .env("MULTIBOT_SESSION_ID", &source.id)
                .kill_on_drop(true)
                .output()
                .await
                .unwrap();
            assert!(
                result.status.success(),
                "{} -> {}: {}",
                source.agent.label(),
                target.agent.label(),
                String::from_utf8_lossy(&result.stderr)
            );
            let receipt = home.join(format!("receipt-{}", target.id));
            wait_for_feature_receipt(
                &receipt,
                &format!("[Message from {} ({})]: {text}", source.title, source.id),
            )
            .await;
            assert!(
                fs::read_to_string(receipt)
                    .unwrap()
                    .contains(&format!("BIN {}", env!("CARGO_BIN_EXE_multibotd")))
            );
        }
    }
    daemon.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn two_stdio_daemons_forward_user_queue_cancel_steer_interrupt_and_archive() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("multi-owner");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    let agent = bins.join("claude");
    fs::write(
        &agent,
        r#"#!/usr/bin/python3
import json, os, signal, sys
signal.signal(signal.SIGINT, lambda *_: sys.exit(0))
with open(os.path.join(os.environ['HOME'], 'delivered'), 'a') as out:
    out.write(json.dumps({'pid': os.getpid(), 'text': json.loads(sys.stdin.readline())['message']['content']}) + '\n')
    out.flush()
signal.pause()
"#,
    )
    .unwrap();
    fs::set_permissions(agent, fs::Permissions::from_mode(0o700)).unwrap();
    let receipt = home.join("delivered");
    let mut a = FeatureDaemon::start(&home).await;
    let mut b = FeatureDaemon::start(&home).await;
    let send = |text: String, request: &str| ClientRequest::SendPrompt {
        session_id: "shared".into(),
        agent: AgentKind::Claude,
        cwd: Some(home.to_string_lossy().into()),
        text,
        options: None,
        client_request_id: Some(request.into()),
    };
    a.send(send("first turn".into(), "req-a")).await;
    assert!(
        matches!(a.reply().await, ServerEvent::SendAccepted { queue_id: None, client_request_id: Some(id), .. } if id == "req-a")
    );
    wait_for_feature_receipt(&receipt, "first turn").await;
    b.send(send("x".repeat(512 * 1024), "oversized")).await;
    assert!(
        matches!(b.reply().await, ServerEvent::Error { code, message } if code == "send_failed" && message.contains("Request too large"))
    );
    let text = format!("ordinary large prompt {}", "x".repeat(40 * 1024));
    b.send(send(text.clone(), "req-b1")).await;
    let ServerEvent::SendAccepted {
        queue_id: Some(qid1),
        client_request_id: Some(id),
        ..
    } = b.reply().await
    else {
        panic!("forwarded send must queue");
    };
    assert_eq!(id, "req-b1");
    b.send(send("never delivered".into(), "req-b2")).await;
    let ServerEvent::SendAccepted {
        queue_id: Some(qid2),
        client_request_id: Some(id),
        ..
    } = b.reply().await
    else {
        panic!("second forwarded send must queue");
    };
    assert_eq!(id, "req-b2");
    assert_ne!(qid1, qid2);
    b.send(ClientRequest::CancelQueuedPrompt {
        session_id: "shared".into(),
        message_id: qid2.clone(),
    })
    .await;
    assert!(
        matches!(b.next().await, ServerEvent::PromptStatus { message_id, status, .. } if message_id == qid2 && status == "cancelled")
    );
    b.send(ClientRequest::ForceSendQueuedPrompt {
        session_id: "shared".into(),
        message_id: qid1.clone(),
    })
    .await;
    assert!(
        matches!(b.next().await, ServerEvent::PromptStatus { message_id, status, .. }
        if message_id == qid1 && status == "forcing")
    );
    wait_for_feature_receipt(&receipt, "ordinary large prompt").await;
    b.send(ClientRequest::SteerSession {
        session_id: "shared".into(),
        agent: AgentKind::Claude,
        cwd: None,
        text: "steered".into(),
        options: None,
    })
    .await;
    let ServerEvent::PromptStatus {
        status, preview, ..
    } = b.next().await
    else {
        panic!("steering response missing");
    };
    assert_eq!(status, "forcing");
    assert_eq!(preview.as_deref(), Some("steered"));
    wait_for_feature_receipt(&receipt, "steered").await;
    let rows: Vec<serde_json::Value> = fs::read_to_string(&receipt)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[1]["text"], text,
        "ordinary prompt must not gain a cross-session envelope"
    );
    assert_eq!(rows[2]["text"], "steered");
    b.send(ClientRequest::ArchiveSession {
        session_id: "shared".into(),
        agent: AgentKind::Claude,
        source_path: String::new(),
        kill_process: true,
    })
    .await;
    assert!(matches!(
        b.reply().await,
        ServerEvent::SessionArchived { archived: true, .. }
    ));
    let pid = rows[2]["pid"].as_u64().unwrap();
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "archive must reap owner's live child"
    );
    b.send(ClientRequest::InterruptSession {
        session_id: "shared".into(),
        agent: AgentKind::Claude,
    })
    .await;
    assert!(matches!(
        b.reply().await,
        ServerEvent::SessionInterrupted { ok: false, .. }
    ));
    assert_eq!(fs::read_to_string(&receipt).unwrap().lines().count(), 3);
    a.stop().await;
    b.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn one_shot_cli_failure_reports_nonzero_status_and_stderr() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("one-shot-failure");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    let agent = bins.join("claude");
    fs::write(
        &agent,
        "#!/bin/sh\nprintf 'authentication expired\\n' >&2\nexit 17\n",
    )
    .unwrap();
    fs::set_permissions(agent, fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = FeatureDaemon::start(&home).await;
    daemon
        .send(ClientRequest::SendPrompt {
            session_id: "failed".into(),
            agent: AgentKind::Claude,
            cwd: None,
            text: "hello".into(),
            options: None,
            client_request_id: None,
        })
        .await;
    loop {
        if let ServerEvent::PromptStatus {
            session_id,
            status,
            detail,
            ..
        } = daemon.next().await
        {
            assert_eq!(session_id, "failed");
            assert_eq!(status, "failed");
            assert!(
                detail.contains("17") && detail.contains("authentication expired"),
                "{detail}"
            );
            break;
        }
    }
    daemon.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn unarchive_immediately_before_send_accepts_every_harness() {
    use std::os::unix::fs::PermissionsExt;
    for agent in [
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Claude,
        AgentKind::Codex,
    ] {
        let home = temp_home("unarchive-send");
        let bins = home.join(".local/bin");
        fs::create_dir_all(&bins).unwrap();
        for name in ["agy", "pi", "claude", "codex"] {
            let bin = bins.join(name);
            fs::write(
                &bin,
                "#!/bin/sh\nprintf '%s' accepted > \"$HOME/receipt\"\n",
            )
            .unwrap();
            fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut daemon = FeatureDaemon::start(&home).await;
        daemon
            .send(ClientRequest::SpawnSession {
                agent,
                cwd: home.to_string_lossy().into(),
                title: None,
                initial_prompt: None,
                options: None,
            })
            .await;
        let ServerEvent::SessionSpawned { session } = daemon.reply().await else {
            panic!("spawn failed")
        };
        daemon
            .send(ClientRequest::ArchiveSession {
                session_id: session.id.clone(),
                agent,
                source_path: session.source_path.clone(),
                kill_process: false,
            })
            .await;
        daemon
            .send(ClientRequest::SendPrompt {
                client_request_id: None,
                session_id: session.id.clone(),
                agent,
                cwd: session.cwd.clone(),
                text: "blocked".into(),
                options: None,
            })
            .await;
        loop {
            if let ServerEvent::Error { message, .. } = daemon.next().await {
                assert!(message.contains("Session is archived"), "{message}");
                break;
            }
        }
        assert!(!home.join("receipt").exists());
        daemon
            .send(ClientRequest::UnarchiveSession {
                session_id: session.id.clone(),
            })
            .await;
        daemon
            .send(ClientRequest::SendPrompt {
                client_request_id: None,
                session_id: session.id,
                agent,
                cwd: session.cwd,
                text: "accepted".into(),
                options: None,
            })
            .await;
        loop {
            match daemon.next().await {
                ServerEvent::SendAccepted { .. } => break,
                ServerEvent::Error { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        wait_for_feature_receipt(&home.join("receipt"), "accepted").await;
        daemon.stop().await;
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn newly_spawned_codex_chat_streams_resumes_and_is_discovered() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("new-codex");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    let agent = bins.join("codex");
    fs::write(&agent, r#"#!/bin/sh
printf '%s\n' "$@" >> "$HOME/arguments"
printf '%s\n' '{"type":"thread.started","thread_id":"native-codex-thread"}' '{"type":"item.completed","item":{"type":"agent_message","id":"reply","text":"Codex reply"}}'
"#).unwrap();
    fs::set_permissions(agent, fs::Permissions::from_mode(0o700)).unwrap();
    let native = home.join(".codex/sessions/existing.jsonl");
    fs::create_dir_all(native.parent().unwrap()).unwrap();
    fs::write(&native, "native transcript stays untouched\n").unwrap();
    let mut daemon = FeatureDaemon::start(&home).await;
    daemon
        .send(ClientRequest::SpawnSession {
            agent: AgentKind::Codex,
            cwd: home.to_string_lossy().into(),
            title: Some("New Codex".into()),
            initial_prompt: Some("First prompt".into()),
            options: None,
        })
        .await;
    let session = loop {
        if let ServerEvent::SessionSpawned { session } = daemon.next().await {
            break session;
        }
    };
    let sink = home
        .join(".multibot/codex")
        .join(format!("{}.jsonl", session.id));
    assert_eq!(session.source_path, sink.to_string_lossy());
    for turn in 1..=2 {
        loop {
            if matches!(
                daemon.next().await,
                ServerEvent::HistoryAppend {
                    working: Some(false),
                    ..
                }
            ) {
                break;
            }
        }
        let transcript = fs::read_to_string(&sink).unwrap();
        assert!(transcript.contains("First prompt"));
        assert!(transcript.contains("Codex reply"));
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(home.join(".multibot/metadata.json")).unwrap())
                .unwrap();
        assert_eq!(
            metadata["sessions"][&session.id]["native_session_id"],
            "native-codex-thread"
        );
        if turn == 1 {
            assert!(
                fs::read_to_string(home.join("arguments"))
                    .unwrap()
                    .starts_with("exec\n--json\n")
            );
            daemon
                .send(ClientRequest::SendPrompt {
                    session_id: session.id.clone(),
                    agent: AgentKind::Codex,
                    cwd: session.cwd.clone(),
                    text: "Follow-up".into(),
                    options: None,
                    client_request_id: None,
                })
                .await;
        }
    }
    assert!(
        fs::read_to_string(home.join("arguments"))
            .unwrap()
            .contains("exec\n--json\nresume\nnative-codex-thread\n")
    );
    daemon
        .send(ClientRequest::ListSessions {
            limit: Some(50),
            include_archived: None,
        })
        .await;
    let sessions = loop {
        if let ServerEvent::Sessions { sessions } = daemon.next().await {
            break sessions;
        }
    };
    assert!(
        sessions
            .iter()
            .any(|s| s.id == session.id && s.source_path == session.source_path)
    );
    assert_eq!(
        fs::read_to_string(&native).unwrap(),
        "native transcript stays untouched\n"
    );
    assert_eq!(fs::read_dir(native.parent().unwrap()).unwrap().count(), 1);
    daemon.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn claude_stdio_approval_requests_replay_and_accept_allow_and_deny() {
    use multibot_proto::{PermissionDecision, PermissionLevel, SessionOptions};
    use std::os::unix::fs::PermissionsExt;
    for (mode, text, decision) in [
        (
            PermissionLevel::Auto,
            "allow",
            PermissionDecision::AllowOnce,
        ),
        (
            PermissionLevel::Ask,
            "deny",
            PermissionDecision::Deny {
                message: Some("Not this command".into()),
            },
        ),
    ] {
        let home = temp_home("stdio-approval");
        let bins = home.join(".local/bin");
        fs::create_dir_all(&bins).unwrap();
        let bin = bins.join("claude");
        fs::write(&bin, r#"#!/usr/bin/python3
import json, os, sys
args = sys.argv[1:]
assert args[args.index('--input-format') + 1] == 'stream-json'
assert args[args.index('--permission-prompt-tool') + 1] == 'stdio'
message = json.loads(sys.stdin.readline())
text = message['message']['content']
assert message['type'] == 'user'
assert args[args.index('--permission-mode') + 1] == ('auto' if text == 'allow' else 'default')
print(json.dumps({'type':'control_request','request_id':'approval','request':{'subtype':'can_use_tool','tool_name':'Bash','input':{'command':'echo safe'},'permission_suggestions':[{'type':'setMode','mode':'acceptEdits','destination':'session'}]}}), flush=True)
response = json.loads(sys.stdin.readline())
assert response['type'] == 'control_response'
assert response['response']['request_id'] == 'approval'
assert response['response']['subtype'] == 'success'
result = response['response']['response']
if text == 'allow':
    assert result == {'behavior':'allow','updatedInput':{'command':'echo safe'}}
else:
    assert result == {'behavior':'deny','message':'Not this command'}
print('{"type":"result","subtype":"success"}', flush=True)
assert sys.stdin.read() == ''
with open(os.path.join(os.environ['HOME'], 'approval-receipt'), 'w') as out:
    out.write(text)
"#).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let mut daemon = FeatureDaemon::start(&home).await;
        daemon
            .send(ClientRequest::SpawnSession {
                agent: AgentKind::Claude,
                cwd: home.to_string_lossy().into(),
                title: Some("Approval".into()),
                initial_prompt: None,
                options: None,
            })
            .await;
        let ServerEvent::SessionSpawned { session } = daemon.reply().await else {
            panic!("spawn failed");
        };
        daemon
            .send(ClientRequest::SendPrompt {
                session_id: session.id.clone(),
                agent: AgentKind::Claude,
                cwd: session.cwd.clone(),
                text: text.into(),
                options: Some(SessionOptions {
                    permission: Some(mode),
                    ..Default::default()
                }),
                client_request_id: None,
            })
            .await;
        let prompt = loop {
            if let ServerEvent::PermissionRequest { prompt } = daemon.next().await {
                break prompt;
            }
        };
        assert_eq!(prompt.session_id, session.id);
        assert_eq!(prompt.summary, "echo safe");
        assert!(prompt.can_allow_for_session);
        daemon
            .send(ClientRequest::WatchSession {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent: session.agent,
                skip_initial_history: false,
            })
            .await;
        assert!(
            matches!(daemon.next().await, ServerEvent::PermissionRequest { prompt:replayed } if replayed == prompt)
        );
        daemon
            .send(ClientRequest::ListSessions {
                limit: Some(50),
                include_archived: Some(true),
            })
            .await;
        loop {
            if let ServerEvent::Sessions { sessions } = daemon.next().await {
                let listed = sessions
                    .iter()
                    .find(|s| s.id == session.id)
                    .expect("pending chat missing from listing");
                assert!(listed.waiting_for_permission);
                assert!(listed.needs_attention);
                break;
            }
        }
        daemon
            .send(ClientRequest::RespondPermission {
                session_id: session.id.clone(),
                request_id: prompt.request_id.clone(),
                decision,
            })
            .await;
        loop {
            if let ServerEvent::PermissionResolved {
                session_id,
                request_id,
            } = daemon.next().await
            {
                assert_eq!(session_id, session.id);
                assert_eq!(request_id, prompt.request_id);
                break;
            }
        }
        wait_for_feature_receipt(&home.join("approval-receipt"), text).await;
        daemon.stop().await;
        fs::remove_dir_all(home).unwrap();
    }
}

#[tokio::test]
async fn projects_dir_env_drives_listing_and_new_folders() {
    let home = temp_home("projects-dir");
    fs::create_dir_all(home.join("Documents/GitHub/windows-stuff")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_multibotd"))
        .arg("--stdio")
        .env("MULTIBOT_DISABLE_HUB", "1")
        .env("MULTIBOT_DISABLE_GH_REPOS", "1")
        .env("MULTIBOT_PROJECTS_DIR", "~/Documents/GitHub")
        .env("HOME", &home)
        .env("TMUX_TMPDIR", &home)
        .env_remove("TMUX")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let root = home.join("Documents/GitHub").to_string_lossy().into_owned();

    for request in [
        ClientRequest::ListProjectDirs,
        ClientRequest::CreateProjectDir {
            name: "fresh".into(),
            clone_url: None,
        },
    ] {
        let creates = matches!(request, ClientRequest::CreateProjectDir { .. });
        stdin
            .write_all(encode_line(&request).unwrap().as_bytes())
            .await
            .unwrap();
        let mut ready_path = None;
        let directories = loop {
            let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
                .await
                .expect("timed out waiting for project folders")
                .unwrap()
                .expect("daemon closed stdout unexpectedly");
            match decode_line::<ServerEvent>(&line).unwrap() {
                ServerEvent::ProjectDirReady { path, .. } => ready_path = Some(path),
                ServerEvent::ProjectDirs { directories, .. } => break directories,
                _ => {}
            }
        };
        let fresh = format!("{root}/fresh");
        assert!(directories.contains(&root), "{directories:?}");
        assert!(directories.contains(&format!("{root}/windows-stuff")));
        assert_eq!(directories.contains(&fresh), creates);
        assert_eq!(ready_path, creates.then_some(fresh));
    }
    drop(stdin);
    drop(child);
    let _ = fs::remove_dir_all(home);
}

#[tokio::test]
async fn a_voice_transcript_stays_silent_until_the_next_accepted_human_prompt() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("voice-transcript");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    let agent = bins.join("pi");
    fs::write(
        &agent,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$HOME/arguments\"\n",
    )
    .unwrap();
    fs::set_permissions(agent, fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = FeatureDaemon::start(&home).await;
    daemon
        .send(ClientRequest::SpawnSession {
            agent: AgentKind::Pi,
            cwd: home.to_string_lossy().into(),
            title: None,
            initial_prompt: None,
            options: None,
        })
        .await;
    let ServerEvent::SessionSpawned { session } = daemon.reply().await else {
        panic!("spawn failed")
    };
    let prompt = |text: &str| ClientRequest::SendPrompt {
        client_request_id: None,
        session_id: session.id.clone(),
        agent: AgentKind::Pi,
        cwd: session.cwd.clone(),
        text: text.into(),
        options: None,
    };

    daemon
        .send(ClientRequest::SaveVoiceTranscript {
            session_id: session.id.clone(),
            session_title: "Release train".into(),
            turns: vec![multibot_proto::VoiceTranscriptEntry {
                role: "user".into(),
                text: "Is the release live".into(),
                session_title: None,
            }],
        })
        .await;
    loop {
        match daemon.next().await {
            ServerEvent::VoiceTranscriptSaved {
                session_id,
                turn_count,
                ..
            } => {
                assert_eq!((session_id, turn_count), (session.id.clone(), 1));
                break;
            }
            ServerEvent::PromptStatus { .. } | ServerEvent::SendAccepted { .. } => {
                panic!("saving a transcript must not start a turn")
            }
            ServerEvent::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    let arguments = home.join("arguments");
    assert!(!arguments.exists());

    // A refused prompt must hand the transcript on to the next one.
    daemon
        .send(ClientRequest::ArchiveSession {
            session_id: session.id.clone(),
            agent: AgentKind::Pi,
            source_path: session.source_path.clone(),
            kill_process: false,
        })
        .await;
    daemon.send(prompt("refused message")).await;
    loop {
        if let ServerEvent::Error { message, .. } = daemon.next().await {
            assert!(message.contains("Session is archived"), "{message}");
            break;
        }
    }
    daemon
        .send(ClientRequest::UnarchiveSession {
            session_id: session.id.clone(),
        })
        .await;
    daemon.send(prompt("first message")).await;
    wait_for_feature_receipt(&arguments, "first message").await;
    daemon.send(prompt("second message")).await;
    wait_for_feature_receipt(&arguments, "second message").await;

    let sent = fs::read_to_string(&arguments).unwrap();
    assert!(!sent.contains("refused message"), "{sent}");
    assert_eq!(sent.matches("User: Is the release live").count(), 1, "{sent}");
    assert!(
        sent.contains("[End voice call transcript FYI]\n\nfirst message\n"),
        "{sent}"
    );
    daemon.stop().await;
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn a_voice_turn_delivers_its_screenshot_to_claude_within_the_memory_budget() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("voice-images");
    let bins = home.join(".local/bin");
    fs::create_dir_all(&bins).unwrap();
    let claude = bins.join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"media_type":"image/png","data":"iVBORw0KGgoA'*) seen=image ;;
    *) seen=text ;;
  esac
  printf '{"type":"result","subtype":"success","is_error":false,"result":"saw %s"}\n' "$seen"
done
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = FeatureDaemon::start(&home).await;
    let screenshot = multibot_proto::VoiceTurnImage {
        media_type: "image/png".into(),
        data_base64: format!("iVBORw0KGgo{}", "A".repeat(128 * 1024 + 1)),
        label: Some("screenshot pasted in composer".into()),
    };
    for (id, images, expected) in [
        ("with-image", vec![screenshot], "saw image"),
        ("without-image", Vec::new(), "saw text"),
    ] {
        daemon
            .send(ClientRequest::VoiceTurn {
                request_id: id.into(),
                target_session_id: "s1".into(),
                prompt: "What is on screen?".into(),
                cwd: None,
                model: None,
                effort: None,
                images,
            })
            .await;
        loop {
            if let ServerEvent::VoiceTurnReply {
                request_id,
                reply,
                error,
            } = daemon.next().await
            {
                assert_eq!(error, None);
                assert_eq!((request_id.as_str(), reply.as_str()), (id, expected));
                break;
            }
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(peak) = read_proc_vm_hwm_kib(daemon.child.id().unwrap()) {
        assert!(peak < 10 * 1024, "daemon peak {peak} KiB exceeds 10 MiB");
    }
    daemon.stop().await;
    fs::remove_dir_all(home).unwrap();
}
