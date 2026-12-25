use super::*;
use crate::providers::read_history_page;
use serde_json::{Value, json};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_home(tag: &str) -> PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "multibotd-harness-rename-{tag}-{}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A renamed session still has to read as renamed after Multibot re-discovers it.
fn renamed_title(agent: AgentKind, path: &Path) -> String {
    let meta = MetadataStore::default();
    let archive = ArchiveStore::default();
    let live = LiveActivity::default();
    let workspaces = crate::server_workspaces::ServerWorkspaceIndex::default();
    let ctx = DiscoveryContext {
        active_session_ids: &HashSet::new(),
        active_session_pids: &HashMap::new(),
        connected_session_ids: &HashSet::new(),
        metadata: &meta,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &workspaces,
    };
    summarize_session_by_agent(agent, path, now_ms(), &ctx).title
}

fn jsonl_last_record(path: &Path) -> Value {
    let body = fs::read_to_string(path).unwrap();
    let last = body.lines().last().unwrap();
    serde_json::from_str(last).unwrap()
}

#[test]
fn claude_rename_appends_the_exact_custom_title_record() {
    let home = temp_home("rename-claude");
    let transcript = home.join(".claude/projects/demo/s1.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"hello\"}}\n",
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.sync_harness_rename(
        "s1",
        AgentKind::Claude,
        transcript.to_string_lossy().as_ref(),
        "Renamed Chat",
        None,
    );
    assert_eq!(
        jsonl_last_record(&transcript),
        json!({"type": "custom-title", "customTitle": "Renamed Chat", "sessionId": "s1"})
    );
    // The earlier transcript rows survive, and discovery reads the new title.
    assert!(
        fs::read_to_string(&transcript)
            .unwrap()
            .starts_with("{\"type\":\"user\"")
    );
    assert_eq!(
        renamed_title(AgentKind::Claude, &transcript),
        "Renamed Chat"
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn pi_rename_appends_a_session_info_row_with_fresh_entry_id() {
    let home = temp_home("rename-pi");
    let transcript = home.join(".pi/agent/sessions/demo/p1.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        "{\"type\":\"session\",\"id\":\"p1\",\"cwd\":\"/repo\"}\n",
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    for title in ["First Name", "Second Name"] {
        mgr.sync_harness_rename(
            "p1",
            AgentKind::Pi,
            transcript.to_string_lossy().as_ref(),
            title,
            None,
        );
    }
    let records: Vec<Value> = fs::read_to_string(&transcript)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 3);
    for (index, record) in records[1..].iter().enumerate() {
        assert_eq!(record["type"], "session_info");
        assert!(record["parentId"].is_null());
        let id = record["id"].as_str().unwrap();
        assert_eq!(id.len(), 8);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            record["name"].as_str().unwrap(),
            if index == 0 {
                "First Name"
            } else {
                "Second Name"
            }
        );
        assert!(
            record["timestamp"]
                .as_str()
                .is_some_and(|ts| ts.contains('.'))
        );
    }
    assert_eq!(renamed_title(AgentKind::Pi, &transcript), "Second Name");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn codex_rename_writes_thread_name_under_the_native_thread_id() {
    let home = temp_home("rename-codex");
    fs::create_dir_all(home.join(".codex")).unwrap();
    let transcript = home.join(".multibot/codex/c1.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"native-1\",\"cwd\":\"/repo\"}}\n",
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.sync_harness_rename(
        "c1",
        AgentKind::Codex,
        transcript.to_string_lossy().as_ref(),
        "Codex Chat",
        Some("native-1"),
    );
    let index = home.join(".codex/session_index.jsonl");
    let record = jsonl_last_record(&index);
    assert_eq!(record["id"], "native-1");
    assert_eq!(record["thread_name"], "Codex Chat");
    assert!(record["updated_at"].as_str().is_some());
    let names = crate::providers::codex_thread_names(&index).unwrap();
    assert_eq!(
        names.get("native-1").map(String::as_str),
        Some("Codex Chat")
    );

    // Without a native id the Multibot id is the thread, and there is no index yet to
    // invent an entry for: a `~/.codex` directory is enough to hold the line.
    mgr.sync_harness_rename(
        "c2",
        AgentKind::Codex,
        home.join(".multibot/codex/missing.jsonl")
            .to_string_lossy()
            .as_ref(),
        "Second Chat",
        None,
    );
    assert_eq!(jsonl_last_record(&index)["id"], "c2");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn codex_rename_is_skipped_without_any_codex_presence() {
    let home = temp_home("rename-codex-absent");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.sync_harness_rename(
        "c1",
        AgentKind::Codex,
        home.join(".multibot/codex/c1.jsonl")
            .to_string_lossy()
            .as_ref(),
        "Ignored",
        None,
    );
    assert!(!home.join(".codex").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn antigravity_rename_preserves_other_tokens_and_escapes_the_title() {
    let home = temp_home("rename-agy");
    let annotations = home.join(".gemini/antigravity-cli/annotations");
    fs::create_dir_all(&annotations).unwrap();
    let conv = "4d5d5535-249c-4d8c-9e7f-123456789abc";
    let annotation = annotations.join(format!("{conv}.pbtxt"));
    fs::write(&annotation, "plan_execute:true\nother:1\n").unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    let title = "He said \"hi\" \\ bye\nignored";
    mgr.sync_harness_rename("agy-1", AgentKind::Antigravity, "", title, Some(conv));
    let body = fs::read_to_string(&annotation).unwrap();
    assert_eq!(
        body,
        "title:\"He said \\\"hi\\\" \\\\ byeignored\" plan_execute:true\nother:1\n"
    );

    // A second rename replaces the same token instead of stacking titles.
    mgr.sync_harness_rename("agy-1", AgentKind::Antigravity, "", "Second", Some(conv));
    let body = fs::read_to_string(&annotation).unwrap();
    assert_eq!(body.matches("title:").count(), 1);
    assert!(body.contains("title:\"Second\""));
    assert!(body.contains("plan_execute:true"));
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn antigravity_rename_creates_the_annotation_for_the_first_title() {
    let home = temp_home("rename-agy-new");
    fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    // The conversation id comes from the `brain/<uuid>/...` transcript layout.
    let transcript = home
        .join(".gemini/antigravity-cli/brain/abcdef12-3456-4789-8abc-def012345678")
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        "{\"type\":\"USER_INPUT\",\"content\":\"hi\"}\n",
    )
    .unwrap();
    mgr.sync_harness_rename(
        "agy-2",
        AgentKind::Antigravity,
        transcript.to_string_lossy().as_ref(),
        "Brain Chat",
        None,
    );
    let annotation =
        home.join(".gemini/antigravity-cli/annotations/abcdef12-3456-4789-8abc-def012345678.pbtxt");
    assert_eq!(
        fs::read_to_string(&annotation).unwrap(),
        "title:\"Brain Chat\"\n"
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn antigravity_rename_also_updates_the_mirror_transcript() {
    let home = temp_home("rename-agy-mirror");
    let mirror = home.join(".multibot/antigravity/agy-3.jsonl");
    fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    fs::write(
        &mirror,
        "{\"type\":\"multibot_meta\",\"session_id\":\"agy-3\",\"title\":\"Old\"}\n",
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.sync_harness_rename(
        "agy-3",
        AgentKind::Antigravity,
        mirror.to_string_lossy().as_ref(),
        "New Mirror Title",
        None,
    );
    assert_eq!(jsonl_last_record(&mirror)["title"], "New Mirror Title");
    // No native antigravity-cli directory, so no annotation is invented.
    assert!(!home.join(".gemini").exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn unsafe_ids_and_foreign_transcripts_are_never_written_to() {
    let home = temp_home("rename-unsafe");
    let outside = temp_home("rename-outside");
    let foreign = outside.join("escape.jsonl");
    fs::write(&foreign, "{\"type\":\"user\"}\n").unwrap();
    let inside = home.join(".claude/../../escape.jsonl");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    for session_id in ["../escape", "a/b", "", "ok\u{0}id"] {
        mgr.sync_harness_rename(
            session_id,
            AgentKind::Claude,
            foreign.to_string_lossy().as_ref(),
            "Nope",
            None,
        );
    }
    mgr.sync_harness_rename(
        "safe-id",
        AgentKind::Claude,
        foreign.to_string_lossy().as_ref(),
        "Nope",
        None,
    );
    mgr.sync_harness_rename(
        "safe-id",
        AgentKind::Pi,
        home.join("not-a-transcript.txt").to_string_lossy().as_ref(),
        "Nope",
        None,
    );
    assert_eq!(
        fs::read_to_string(&foreign).unwrap(),
        "{\"type\":\"user\"}\n"
    );
    assert!(!inside.exists());
    assert!(!home.join(".pi").exists());
    fs::remove_dir_all(home).unwrap();
    fs::remove_dir_all(outside).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dissolve_stops_only_the_external_claude_process_that_owns_the_session() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("dissolve-external-claude");
    let sessions = home.join(".claude/sessions");
    fs::create_dir_all(&sessions).unwrap();
    // One process only: `exec -a claude` renames the argv the safety check reads, and a
    // detached `sleep` child would outlive the signal and tread on the next test run.
    let stub = home.join("claude-stub");
    fs::write(&stub, "#!/bin/bash\nexec -a claude sleep 30\n").unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let mut owned = Command::new(&stub).kill_on_drop(true).spawn().unwrap();
    let mut other = Command::new(&stub).kill_on_drop(true).spawn().unwrap();
    let owned_pid = owned.id().unwrap();
    let other_pid = other.id().unwrap();
    fs::write(
        sessions.join(format!("{owned_pid}.json")),
        json!({"sessionId": "s1", "pid": owned_pid}).to_string(),
    )
    .unwrap();
    fs::write(
        sessions.join(format!("{other_pid}.json")),
        json!({"sessionId": "s2", "pid": other_pid}).to_string(),
    )
    .unwrap();
    // A file with no usable pid must be ignored, not guessed at.
    fs::write(
        sessions.join("broken.json"),
        json!({"sessionId": "s1"}).to_string(),
    )
    .unwrap();
    let transcript = home.join(".claude/projects/demo/s1.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let saved = b"{\"type\":\"user\"}\n";
    fs::write(&transcript, saved).unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.archive_session(
        &mgr.out_tx,
        "s1".into(),
        AgentKind::Claude,
        transcript.to_string_lossy().into(),
        true,
    )
    .await;
    match rx.recv().await.unwrap() {
        ServerEvent::SessionArchived { archived, .. } => assert!(archived),
        other => panic!("expected SessionArchived, got {other:?}"),
    }
    let exited = tokio::time::timeout(Duration::from_secs(10), owned.wait())
        .await
        .expect("owned claude stub must be stopped")
        .unwrap();
    assert!(!exited.success());
    assert!(other.try_wait().unwrap().is_none(), "s2 must stay alive");
    // A dissolve never deletes the transcript.
    assert_eq!(fs::read(&transcript).unwrap(), saved);
    let _ = other.start_kill();
    let _ = other.wait().await;
    fs::remove_dir_all(home).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dissolve_leaves_a_recycled_non_claude_pid_running() {
    let home = temp_home("dissolve-recycled-pid");
    let sessions = home.join(".claude/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let mut sleeper = Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = sleeper.id().unwrap();
    fs::write(
        sessions.join(format!("{pid}.json")),
        json!({"session_id": "s1", "pid": pid}).to_string(),
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.archive_session(
        &mgr.out_tx,
        "s1".into(),
        AgentKind::Claude,
        home.join("missing.jsonl").to_string_lossy().into(),
        true,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        sleeper.try_wait().unwrap().is_none(),
        "a pid whose argv does not say claude must never be signalled"
    );
    let _ = sleeper.start_kill();
    let _ = sleeper.wait().await;
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn pbtxt_title_upsert_handles_escaped_quotes_and_missing_fields() {
    let cases = [
        (
            "plan_execute:true",
            "New",
            "title:\"New\" plan_execute:true",
        ),
        (
            "plan_execute:true title:\"Old\" other:2",
            "New",
            "plan_execute:true title:\"New\" other:2",
        ),
        (
            "title:\"a \\\"quoted\\\" old\" tail:1",
            "b\"c",
            "title:\"b\\\"c\" tail:1",
        ),
        ("", "Only", "title:\"Only\"\n"),
        ("   ", "Only", "title:\"Only\"\n"),
        ("no_title_here", "Only", "title:\"Only\" no_title_here"),
    ];
    for (existing, title, expected) in cases {
        assert_eq!(
            super::super::harness_rename::upsert_pbtxt_title(existing, title),
            expected,
            "existing={existing:?} title={title:?}"
        );
    }
}

#[tokio::test]
async fn rename_session_mirrors_the_title_and_keeps_metadata_authoritative() {
    let home = temp_home("rename-session-mirror");
    let transcript = home.join(".claude/projects/demo/s1.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "{\"type\":\"user\",\"uuid\":\"u1\"}\n").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.rename_session(
        &mgr.out_tx,
        "s1".into(),
        AgentKind::Claude,
        transcript.to_string_lossy().into(),
        "Synced Name".into(),
    );
    match rx.recv().await.unwrap() {
        ServerEvent::SessionUpdated { session } => assert_eq!(session.title, "Synced Name"),
        other => panic!("expected SessionUpdated, got {other:?}"),
    }
    assert_eq!(jsonl_last_record(&transcript)["customTitle"], "Synced Name");
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn rename_session_still_succeeds_when_the_native_write_cannot_land() {
    let home = temp_home("rename-session-no-native");
    // `~/.pi` is a file, so the Pi mirror cannot create anything under it.
    fs::write(home.join(".pi"), "not a directory").unwrap();
    let transcript = home.join(".multibot/pi/p9.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "{\"type\":\"session\",\"id\":\"p9\"}\n").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.rename_session(
        &mgr.out_tx,
        "p9".into(),
        AgentKind::Pi,
        transcript.to_string_lossy().into(),
        "Still Renamed".into(),
    );
    match rx.recv().await.unwrap() {
        ServerEvent::SessionUpdated { session } => {
            assert_eq!(session.title, "Still Renamed");
        }
        other => panic!("a failed native mirror must not fail the rename, got {other:?}"),
    }
    assert_eq!(
        MetadataStore::load(&home)
            .get("p9")
            .unwrap()
            .title
            .as_deref(),
        Some("Still Renamed")
    );
    // The transcript itself is inside `~/.multibot`, which the mirror does accept.
    assert_eq!(jsonl_last_record(&transcript)["name"], "Still Renamed");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn read_history_page_still_serves_the_renamed_transcript() {
    let home = temp_home("rename-history-page");
    let transcript = home.join(".claude/projects/demo/h1.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"hello\"}}\n",
    )
    .unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    mgr.sync_harness_rename(
        "h1",
        AgentKind::Claude,
        transcript.to_string_lossy().as_ref(),
        "Paged",
        None,
    );
    let page = read_history_page(AgentKind::Claude, &transcript, None, None, None, None).unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].text, "hello");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn codex_discovery_reads_a_thread_renamed_outside_multibot() {
    let home = temp_home("rename-codex-discover");
    let transcript = home.join(".codex/sessions/rollout-2026-01-01T00-00-00-native-2.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"native-2\",\"cwd\":\"/repo\"}}\n",
    )
    .unwrap();
    // Only the thread index knows this chat's name: Codex renamed it, not Multibot.
    fs::write(
        home.join(".codex/session_index.jsonl"),
        "{\"id\":\"native-2\",\"thread_name\":\"Old Codex Name\",\"updated_at\":\"2026-01-01T00:00:00Z\"}\n\
         {\"id\":\"native-2\",\"thread_name\":\"Codex Named It\",\"updated_at\":\"2026-01-02T00:00:00Z\"}\n\
         {\"id\":\"other\",\"thread_name\":\"Someone Else\",\"updated_at\":\"2026-01-02T00:00:00Z\"}\n",
    )
    .unwrap();
    assert_eq!(
        renamed_title(AgentKind::Codex, &transcript),
        "Codex Named It",
        "the newest thread_name wins, and only for its own id"
    );
    fs::remove_dir_all(home).unwrap();
}
