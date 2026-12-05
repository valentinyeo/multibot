use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

static COUNTER: AtomicU64 = AtomicU64::new(1);

struct Stub {
    home: PathBuf,
    binary: PathBuf,
}

impl Stub {
    fn new(ending: &str) -> Self {
        let home = std::env::temp_dir().join(format!(
            "multibotd-remote-control-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&home).unwrap();
        let binary = home.join("claude-stub");
        fs::write(
            &binary,
            format!(
                "#!/bin/sh\n\
                 if [ \"$1\" != remote-control ]; then\n\
                   IFS= read -r prompt\n\
                   printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"ok\"}}'\n\
                   exit 0\n\
                 fi\n\
                 printf '%s\\n' \"$$\" \"$PWD\" \"$@\" >> \"$0.log\"\n\
                 {ending}\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        Self { home, binary }
    }

    fn launches(&self) -> Vec<Vec<String>> {
        let lines: Vec<String> = fs::read_to_string(self.binary.with_extension("log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        lines
            .as_chunks::<7>()
            .0
            .iter()
            .map(|chunk| chunk.to_vec())
            .collect()
    }

    async fn wait_launches(&self, count: usize) -> Vec<Vec<String>> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let launches = self.launches();
                if launches.len() >= count {
                    return launches;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("stub did not log bridge launch")
    }

    fn process_manager(&self) -> Arc<ProcessManager> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut manager = ProcessManager::new(self.home.clone(), tx);
        Arc::get_mut(&mut manager).unwrap().remote_control = RemoteControl::new(true);
        manager.set_test_bin_override(Some(self.binary.clone()));
        manager
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

fn bridge_pid(bridges: &HashMap<String, Bridge>, id: &str) -> u32 {
    match &bridges[id] {
        Bridge::Running { child, .. } => child.id().unwrap(),
        Bridge::Backoff(_) => panic!("expected live bridge"),
    }
}

#[tokio::test]
async fn ensure_uses_exact_arguments_cwd_and_is_idempotent() {
    let stub = Stub::new("exec sleep 60");
    let mut bridges = HashMap::new();
    for _ in 0..3 {
        ensure_attached(
            &mut bridges,
            "sid".into(),
            stub.binary.clone(),
            stub.home.clone(),
            "My Claude session".into(),
        )
        .await;
    }
    let pid = bridge_pid(&bridges, "sid");
    let launches = stub.wait_launches(1).await;
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0][0], pid.to_string());
    assert_eq!(launches[0][1], stub.home.to_string_lossy());
    assert_eq!(
        &launches[0][2..],
        [
            "remote-control",
            "--session-id",
            "sid",
            "--name",
            "My Claude session"
        ]
    );
    assert!(alive(pid));
    stop_all(bridges).await;
    assert!(!alive(pid));
}

#[tokio::test]
async fn rename_replaces_bridge_and_same_name_does_not_restart_it() {
    let stub = Stub::new("exec sleep 60");
    let manager = RemoteControl::new(true);
    manager.rename("missing", "Must not attach");
    manager.ensure_attached("sid", &stub.binary, &stub.home, "Old title");
    let old_pid = stub.wait_launches(1).await[0][0].parse::<u32>().unwrap();
    manager.rename("sid", "New title");
    let launches = stub.wait_launches(2).await;
    let new_pid = launches[1][0].parse::<u32>().unwrap();
    assert_ne!(old_pid, new_pid);
    assert!(!alive(old_pid));
    assert!(alive(new_pid));
    assert_eq!(launches[1][6], "New title");
    manager.rename("sid", "New title");
    // A stop for an unknown ID also acknowledges all preceding commands.
    manager.stop("barrier").await;
    assert!(alive(new_pid));
    assert_eq!(stub.launches().len(), 2);
    manager.stop("sid").await;
    assert!(!alive(new_pid));
    manager.stop("sid").await;
    manager.stop_all().await;
}

#[tokio::test]
async fn shutdown_stops_all_bridges_and_prevents_late_attachment() {
    let stub = Stub::new("exec sleep 60");
    let manager = RemoteControl::new(true);
    for id in ["one", "two"] {
        manager.ensure_attached(id, &stub.binary, &stub.home, id);
    }
    let launches = stub.wait_launches(2).await;
    manager.stop_all().await;
    for launch in launches {
        assert!(!alive(launch[0].parse().unwrap()));
    }
    manager.ensure_attached("late", &stub.binary, &stub.home, "Late");
    manager.stop_all().await;
    assert_eq!(stub.launches().len(), 2);
    RemoteControl::new(true).stop_all().await;
}

#[tokio::test]
async fn stop_escalates_when_the_bridge_ignores_term() {
    let stub = Stub::new("trap '' TERM\nexec sleep 60");
    let manager = RemoteControl::new(true);
    manager.ensure_attached("sid", &stub.binary, &stub.home, "Title");
    let pid = stub.wait_launches(1).await[0][0].parse::<u32>().unwrap();
    tokio::time::timeout(Duration::from_secs(5), manager.stop("sid"))
        .await
        .expect("stop must escalate to SIGKILL");
    assert!(!alive(pid));
    manager.stop_all().await;
}

#[tokio::test]
async fn failed_bridge_enters_backoff_instead_of_respawning() {
    let stub = Stub::new("exit 1");
    let mut bridges = HashMap::new();
    ensure_attached(
        &mut bridges,
        "sid".into(),
        stub.binary.clone(),
        stub.home.clone(),
        "Title".into(),
    )
    .await;
    stub.wait_launches(1).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(Bridge::Running { child, .. }) = bridges.get_mut("sid") else {
                panic!("missing child");
            };
            if child.try_wait().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    for _ in 0..20 {
        ensure_attached(
            &mut bridges,
            "sid".into(),
            stub.binary.clone(),
            stub.home.clone(),
            "Title".into(),
        )
        .await;
    }
    assert!(matches!(bridges["sid"], Bridge::Backoff(_)));
    assert_eq!(stub.launches().len(), 1);
    stop_all(bridges).await;
}

#[tokio::test]
async fn safety_policy_and_missing_binary_skip_without_error() {
    let stub = Stub::new("exec sleep 60");
    for (disable, base_url) in [
        (Some("1"), None),
        (Some(" TRUE "), None),
        (Some("yes"), None),
        (Some("on"), None),
        (None, Some("https://custom.example/v1")),
        (None, Some("https://api.anthropic.com.evil.example")),
    ] {
        assert!(!enabled(disable, base_url));
        let manager = RemoteControl::new(enabled(disable, base_url));
        manager.ensure_attached("sid", &stub.binary, &stub.home, "Title");
        manager.stop_all().await;
    }
    for base_url in [
        None,
        Some(""),
        Some("https://api.anthropic.com/"),
        Some("https://api.anthropic.com/v1"),
    ] {
        assert!(enabled(Some("0"), base_url));
    }
    let mut bridges = HashMap::new();
    ensure_attached(
        &mut bridges,
        "missing".into(),
        stub.home.join("missing"),
        stub.home.clone(),
        "Title".into(),
    )
    .await;
    assert!(matches!(bridges["missing"], Bridge::Backoff(_)));
    assert!(stub.launches().is_empty());
}

#[tokio::test]
async fn claude_creation_rename_archive_and_dissolve_manage_the_bridge() {
    for kill_process in [false, true] {
        let stub = Stub::new("exec sleep 60");
        let manager = stub.process_manager();
        let (reply, mut events) = mpsc::unbounded_channel();
        manager
            .spawn_session(
                &reply,
                AgentKind::Claude,
                stub.home.to_string_lossy().into(),
                Some("Created".into()),
                None,
                None,
            )
            .await;
        let ServerEvent::SessionSpawned { session } = events.recv().await.unwrap() else {
            panic!("expected created session");
        };
        assert!(stub.launches().is_empty());
        manager
            .send_prompt(
                &session.id,
                AgentKind::Claude,
                session.cwd.as_deref(),
                "Hello",
                None,
                None,
            )
            .await
            .unwrap();
        let launches = stub.wait_launches(1).await;
        assert_eq!(launches[0][4], session.id);
        assert_eq!(launches[0][6], "Created");
        let old_pid = launches[0][0].parse::<u32>().unwrap();
        manager.rename_session(
            &reply,
            session.id.clone(),
            AgentKind::Claude,
            session.source_path.clone(),
            "Renamed".into(),
        );
        let launches = stub.wait_launches(2).await;
        let new_pid = launches[1][0].parse::<u32>().unwrap();
        assert_eq!(launches[1][6], "Renamed");
        assert!(!alive(old_pid));
        manager
            .archive_session(
                &reply,
                session.id.clone(),
                AgentKind::Claude,
                session.source_path,
                kill_process,
            )
            .await;
        assert!(!alive(new_pid));
        assert!(
            manager
                .send_prompt(
                    &session.id,
                    AgentKind::Claude,
                    None,
                    "Do not revive",
                    None,
                    None
                )
                .await
                .is_err()
        );
        manager.shutdown().await;
        assert_eq!(stub.launches().len(), 2);
    }
}

#[tokio::test]
async fn empty_claude_creation_and_archived_send_never_attach() {
    let stub = Stub::new("exec sleep 60");
    let manager = stub.process_manager();
    let (reply, mut events) = mpsc::unbounded_channel();
    manager
        .spawn_session(
            &reply,
            AgentKind::Claude,
            stub.home.to_string_lossy().into(),
            Some("Empty".into()),
            None,
            None,
        )
        .await;
    let ServerEvent::SessionSpawned { session } = events.recv().await.unwrap() else {
        panic!("expected created session");
    };
    manager
        .archive_session(
            &reply,
            session.id.clone(),
            AgentKind::Claude,
            session.source_path,
            false,
        )
        .await;
    let error = manager
        .send_prompt(
            &session.id,
            AgentKind::Claude,
            session.cwd.as_deref(),
            "Do not revive",
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Session is archived"));
    manager.shutdown().await;
    assert!(stub.launches().is_empty());
}

#[tokio::test]
async fn resumed_claude_prompt_attaches_using_the_session_binary_resolver() {
    let stub = Stub::new("exec sleep 60");
    let manager = stub.process_manager();
    MetadataStore::update(&stub.home, |metadata| {
        metadata.sessions.insert(
            "resumed".into(),
            SessionMetaEntry {
                title: Some("Resumed Claude".into()),
                cwd: Some(stub.home.to_string_lossy().into()),
                agent: Some(AgentKind::Claude),
                ..Default::default()
            },
        );
    })
    .unwrap();
    manager
        .send_prompt(
            "resumed",
            AgentKind::Claude,
            Some(stub.home.to_str().unwrap()),
            "Hello",
            None,
            None,
        )
        .await
        .unwrap();
    let launches = stub.wait_launches(1).await;
    assert_eq!(
        &launches[0][2..],
        [
            "remote-control",
            "--session-id",
            "resumed",
            "--name",
            "Resumed Claude"
        ]
    );
    let pid = launches[0][0].parse::<u32>().unwrap();
    manager.shutdown().await;
    assert!(!alive(pid));
}

#[tokio::test]
async fn non_claude_creation_never_attaches() {
    let stub = Stub::new("exec sleep 60");
    let manager = stub.process_manager();
    let (reply, mut events) = mpsc::unbounded_channel();
    for agent in [
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
        AgentKind::Cursor,
    ] {
        manager
            .spawn_session(
                &reply,
                agent,
                stub.home.to_string_lossy().into(),
                Some("Not Claude".into()),
                None,
                None,
            )
            .await;
        assert!(matches!(
            events.recv().await.unwrap(),
            ServerEvent::SessionSpawned { .. }
        ));
    }
    manager.shutdown().await;
    assert!(stub.launches().is_empty());
}
