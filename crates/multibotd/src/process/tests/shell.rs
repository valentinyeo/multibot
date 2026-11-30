use super::*;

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
