use super::*;
use crate::process::shell::shell_cwd;
use crate::providers::discover_lifecycle_sessions_with_ctx;

/// The row the desktop would list for `id` after a daemon restart.
fn rediscovered(home: &Path, id: &str) -> Option<SessionSummary> {
    let none = HashSet::new();
    let ctx = DiscoveryContext {
        active_session_ids: &none,
        active_session_pids: &HashMap::new(),
        connected_session_ids: &none,
        metadata: &MetadataStore::load(home),
        archive: &ArchiveStore::load(home),
        live: &LiveActivity::default(),
        include_archived: true,
        server_workspaces: &crate::server_workspaces::ServerWorkspaceIndex::default(),
    };
    discover_lifecycle_sessions_with_ctx(home, 1, &ctx)
        .into_iter()
        .find(|session| session.id == id)
}

#[test]
fn shell_without_a_project_opens_in_the_home_folder() {
    let home = temp_home("shell-cwd");
    for cwd in ["", " ", "~", "."] {
        let resolved = shell_cwd(&home, cwd.into());
        assert_eq!(resolved, home.to_string_lossy(), "{cwd:?}");
        assert!(validate_cwd(&resolved).is_ok());
    }
    assert_eq!(shell_cwd(&home, "/srv/app".into()), "/srv/app");
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn local_windows_shell_is_listed_dissolved_and_reopened_with_its_program_and_folder() {
    let home = temp_home("win-shell");
    let repo = home.join("repo").to_string_lossy().into_owned();
    fs::create_dir_all(&repo).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);

    for (id, shell, title) in [
        ("term-1", LocalWindowsShell::Pwsh, "PowerShell · repo"),
        ("term-2", LocalWindowsShell::Cmd, "CMD · repo"),
    ] {
        mgr.record_win_shell(&mgr.out_tx, id.into(), repo.clone(), None, shell);
        let Some(ServerEvent::SessionSpawned { session: spawned }) = rx.recv().await else {
            panic!("expected SessionSpawned");
        };
        assert_eq!(spawned.agent, AgentKind::Shell);
        assert_eq!(spawned.title, title);
        assert_eq!(spawned.cwd.as_deref(), Some(repo.as_str()));
        assert_eq!(
            LocalWindowsShell::from_source_path(&spawned.source_path),
            Some(shell)
        );

        let listed = rediscovered(&home, id).expect("live local shell must be listed");
        assert!(!listed.archived);
        assert_eq!(listed.title, spawned.title);
        assert_eq!(listed.source_path, spawned.source_path);

        mgr.archive_session(
            &mgr.out_tx,
            id.into(),
            AgentKind::Shell,
            spawned.source_path.clone(),
            true,
        )
        .await;
        assert!(matches!(
            rx.recv().await,
            Some(ServerEvent::SessionArchived { archived: true, .. })
        ));
        let dissolved = rediscovered(&home, id).expect("dissolved shell stays in history");
        assert!(dissolved.archived && dissolved.archive_kill_process);
        assert_eq!(dissolved.cwd, spawned.cwd);

        mgr.unarchive_session(&mgr.out_tx, id.into());
        assert!(matches!(
            rx.recv().await,
            Some(ServerEvent::SessionArchived { archived: false, .. })
        ));
        let reopened = rediscovered(&home, id).expect("reopened shell must be listed");
        assert!(!reopened.archived);
        assert_eq!(reopened.cwd, spawned.cwd);
        assert_eq!(reopened.source_path, spawned.source_path);
    }
    fs::remove_dir_all(home).unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn spawning_a_shell_on_windows_records_the_chosen_program_in_the_home_folder() {
    let home = temp_home("win-shell-spawn");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mgr = ProcessManager::new(home.clone(), tx);
    for (model, shell) in [
        (None, LocalWindowsShell::Pwsh),
        (Some("cmd".to_string()), LocalWindowsShell::Cmd),
    ] {
        let options = SessionOptions {
            model,
            ..Default::default()
        };
        mgr.spawn_session(
            &mgr.out_tx,
            AgentKind::Shell,
            "~".into(),
            None,
            None,
            Some(options),
        )
        .await;
        match rx.recv().await.unwrap() {
            ServerEvent::SessionSpawned { session } => {
                assert!(session.id.starts_with("term-"));
                assert_eq!(session.source_path, shell.source_path(&session.id));
                assert_eq!(session.cwd.as_deref(), Some(&*home.to_string_lossy()));
            }
            other => panic!("expected SessionSpawned, got {other:?}"),
        }
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn shell_client_ids_and_ttys_reject_traversal_and_controls() {
    for id in [
        "",
        "../",
        "/",
        "a..b",
        "a/b",
        "a\\b",
        "a\n",
        "$(evil)",
        &"a".repeat(65),
    ] {
        assert!(!multibot_proto::valid_shell_client_id(id), "{id:?}");
    }
    assert!(multibot_proto::valid_shell_client_id("MB_client-123"));
    for tty in [
        "",
        "/tmp/pts/1",
        "/dev/../etc/passwd",
        "/dev/pts/1\n/dev/pts/2",
        "/dev/a b",
    ] {
        assert!(validate_client_tty(tty).is_err(), "{tty:?}");
    }
    assert_eq!(validate_client_tty("/dev/pts/12\n").unwrap(), "/dev/pts/12");
}

#[tokio::test]
async fn shell_client_invalid_requests_emit_correlated_errors() {
    let home = temp_home("switch-invalid");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let manager = ProcessManager::new(home.clone(), tx);
    for (client, session) in [
        ("../", "ok"),
        ("", "ok"),
        ("/", "ok"),
        ("client", "bad\nname"),
    ] {
        manager
            .switch_shell_client(&manager.out_tx, client.into(), session.into())
            .await;
        assert!(
            matches!(rx.recv().await, Some(ServerEvent::Error { code, message })
                if code == "switch_shell_client_failed" && message.starts_with(&format!("{client}:")))
        );
    }
    let dir = home.join(".multibot/clients");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("client.tty"), "/tmp/not-a-tty\n").unwrap();
    manager
        .switch_shell_client(&manager.out_tx, "client".into(), "ok".into())
        .await;
    assert!(
        matches!(rx.recv().await, Some(ServerEvent::Error { code, .. }) if code == "switch_shell_client_failed")
    );
    assert!(!dir.join("client.tty").exists());
    fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn shell_client_switches_a_real_tmux_client_in_place() {
    if std::process::Command::new("tmux")
        .arg("-V")
        .output()
        .is_err()
    {
        return;
    }
    let home = temp_home("switch-real");
    let socket = home.join("tmux.sock");
    let socket = socket.to_str().unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::process::Command::new("tmux")
                .env_remove("TMUX")
                .args([
                    "-S",
                    self.0.join("tmux.sock").to_str().unwrap(),
                    "kill-server",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(home.clone());
    for name in ["a", "b"] {
        assert!(
            Command::new("tmux")
                .env_remove("TMUX")
                .args([
                    "-S",
                    socket,
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    name
                ])
                .status()
                .await
                .unwrap()
                .success()
        );
    }
    let registration = home.join(".multibot/clients/client.tty");
    fs::create_dir_all(registration.parent().unwrap()).unwrap();
    fs::write(&registration, "").unwrap();
    let mut client = Command::new("script")
        .env_remove("TMUX")
        .env("TERM", "xterm")
        .args([
            "-q",
            "-c",
            &format!(
                "stty rows 37 cols 109; sleep 0.1; tty > '{}' && exec tmux -S '{socket}' attach-session -t '=a'",
                registration.display()
            ),
            "/dev/null",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let clients = || async {
        let output = Command::new("tmux")
            .env_remove("TMUX")
            .args([
                "-S",
                socket,
                "list-clients",
                "-F",
                "#{client_pid} #{session_name}",
            ])
            .output()
            .await
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(
        Command::new("tmux")
            .env_remove("TMUX")
            .args([
                "-S",
                socket,
                "set-window-option",
                "-t",
                "=b",
                "window-size",
                "manual"
            ])
            .status()
            .await
            .unwrap()
            .success()
    );
    switch_shell_client_at(&home, "client", "b", Some(socket))
        .await
        .unwrap();
    let size_policy = Command::new("tmux")
        .env_remove("TMUX")
        .args([
            "-S",
            socket,
            "show-window-options",
            "-t",
            "=b",
            "-v",
            "window-size",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(size_policy.stdout).unwrap().trim(),
        "latest"
    );
    let size = Command::new("tmux")
        .env_remove("TMUX")
        .args([
            "-S",
            socket,
            "list-windows",
            "-t",
            "=b",
            "-F",
            "#{window_width}x#{window_height}",
        ])
        .output()
        .await
        .unwrap();
    // The terminal's 37th row belongs to tmux's status bar.
    assert_eq!(String::from_utf8(size.stdout).unwrap().trim(), "109x36");

    let initial = clients().await;
    assert_eq!(initial.lines().count(), 1);
    assert!(initial.trim().ends_with(" b"));
    switch_shell_client_at(&home, "client", "a", Some(socket))
        .await
        .unwrap();
    assert_eq!(clients().await, initial.replace(" b\n", " a\n"));
    switch_shell_client_at(&home, "client", "b", Some(socket))
        .await
        .unwrap();
    assert_eq!(clients().await, initial);
    assert!(
        switch_shell_client_at(&home, "client", "does-not-exist", Some(socket))
            .await
            .is_err()
    );
    assert!(!registration.exists());
    client.kill().await.unwrap();
    client.wait().await.unwrap();
}
