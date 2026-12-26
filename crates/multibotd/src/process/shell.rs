use super::*;
use crate::providers::win_shell;

/// Folder a Shell opens in: "no project" (empty, `~` or `.`) means the host's home folder.
pub(super) fn shell_cwd(home: &Path, cwd: String) -> String {
    match cwd.trim() {
        "" | "~" | "." => home.to_string_lossy().into_owned(),
        _ => cwd,
    }
}

pub(super) fn validate_client_tty(tty: &str) -> Result<&str> {
    let tty = tty.trim();
    if !tty.starts_with("/dev/")
        || tty.len() > 1024
        || tty.chars().any(|c| c.is_control() || c.is_whitespace())
        || Path::new(tty)
            .components()
            .skip(1)
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(anyhow!("Invalid shell client TTY"));
    }
    Ok(tty)
}

pub(super) async fn switch_shell_client_at(
    home: &Path,
    client_id: &str,
    session_id: &str,
    socket: Option<&str>,
) -> Result<()> {
    if !multibot_proto::valid_shell_client_id(client_id) {
        return Err(anyhow!("Invalid shell client ID"));
    }
    if !multibot_proto::valid_shell_session_id(session_id) {
        return Err(anyhow!("Invalid tmux session ID"));
    }
    let registration = home
        .join(".multibot/clients")
        .join(format!("{client_id}.tty"));
    // A console HWND can appear before SSH has registered and attached its remote TTY.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let result = async {
            let content = tokio::fs::read_to_string(&registration).await?;
            if content.trim().is_empty() {
                return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock).into());
            }
            let tty = validate_client_tty(&content)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                if !tokio::fs::metadata(tty).await?.file_type().is_char_device() {
                    return Err(anyhow!("Shell client TTY is not a device"));
                }
                let mut command = Command::new("tmux");
                if let Some(socket) = socket {
                    command.args(["-S", socket]);
                }
                let output = command
                    .env_remove("TMUX")
                    .args(["switch-client", "-c", tty, "-t", &format!("={session_id}")])
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output()
                    .await?;
                if !output.status.success() {
                    return Err(anyhow!(
                        "tmux switch-client: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
                Ok(tty.to_owned())
            }
            #[cfg(not(unix))]
            {
                let _ = (tty, socket);
                Err(anyhow!("Embedded tmux shell sessions require Linux/macOS"))
            }
        };
        let result: Result<String> = tokio::time::timeout_at(deadline, result)
            .await
            .unwrap_or_else(|_| Err(anyhow!("Timed out switching shell client")));
        match result {
            Ok(tty) => {
                #[cfg(unix)]
                {
                    let target = format!("={session_id}");
                    for args in [
                        &["set-window-option", "-t", &target, "window-size", "latest"][..],
                        &["refresh-client", "-t", &tty][..],
                    ] {
                        let mut command = Command::new("tmux");
                        if let Some(socket) = socket {
                            command.args(["-S", socket]);
                        }
                        let _ = tokio::time::timeout(
                            Duration::from_secs(1),
                            command
                                .env_remove("TMUX")
                                .args(args)
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .kill_on_drop(true)
                                .status(),
                        )
                        .await;
                    }
                }
                #[cfg(not(unix))]
                let _ = tty;
                return Ok(());
            }
            Err(error) => {
                let waiting_for_attach = error.downcast_ref::<std::io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::WouldBlock
                    )
                }) || error.to_string().contains("can't find client");
                if waiting_for_attach && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                let _ = tokio::fs::remove_file(&registration).await;
                return Err(error);
            }
        }
    }
}

impl ProcessManager {
    /// Registers a local Windows shell. The desktop owns the console process, so the daemon
    /// only has to remember the session; `cwd` is already validated.
    pub(super) fn record_win_shell(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
        cwd: String,
        title: Option<&str>,
        shell: LocalWindowsShell,
    ) {
        let entry = SessionMetaEntry {
            title: title
                .and_then(sanitize_title)
                .or_else(|| sanitize_title(&win_shell::describe(shell.label(), &cwd))),
            agent: Some(AgentKind::Shell),
            source_path: Some(shell.source_path(&session_id)),
            cwd: Some(cwd),
            updated_at_ms: now_ms(),
            ..Default::default()
        };
        let session = win_shell::summary(&session_id, &entry);
        if let Err(err) = MetadataStore::update(&self.home, |meta| {
            meta.sessions.insert(session_id, entry);
        }) {
            let _ = reply.send(ServerEvent::Error {
                code: "spawn_failed".into(),
                message: format!("Failed to save session metadata: {err}"),
            });
            return;
        }
        if let Some(mut session) = session {
            crate::providers::repo_favicon::populate(
                &self.home,
                std::slice::from_mut(&mut session),
            );
            let _ = reply.send(ServerEvent::SessionSpawned { session });
        }
    }

    pub async fn switch_shell_client(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        client_id: String,
        session_id: String,
    ) {
        let socket = std::env::var("TMUX").ok().and_then(|value| {
            value
                .split(',')
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
        if let Err(error) =
            switch_shell_client_at(&self.home, &client_id, &session_id, socket.as_deref()).await
        {
            let _ = reply.send(ServerEvent::Error {
                code: "switch_shell_client_failed".into(),
                // Correlate failures without changing the existing Error wire shape.
                message: format!("{client_id}: {error}"),
            });
        }
    }
}
