use super::*;
use tokio::sync::oneshot;
use tokio::time::Instant;

const RETRY_DELAY: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_millis(500);

pub(super) struct RemoteControl {
    enabled: bool,
    state: Mutex<ManagerState>,
}

enum ManagerState {
    Idle,
    Running(mpsc::UnboundedSender<Request>),
    Stopped,
}

enum Request {
    Ensure {
        session_id: String,
        binary: PathBuf,
        cwd: PathBuf,
        title: String,
    },
    Rename {
        session_id: String,
        title: String,
    },
    Stop {
        session_id: String,
        done: oneshot::Sender<()>,
    },
    Shutdown(oneshot::Sender<()>),
}

#[allow(clippy::large_enum_variant)]
enum Bridge {
    Running {
        child: Child,
        binary: PathBuf,
        cwd: PathBuf,
        title: String,
    },
    Backoff(Instant),
}

impl RemoteControl {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            state: Mutex::new(ManagerState::Idle),
        }
    }

    fn send(&self, request: Request) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*state, ManagerState::Idle) {
            // Renaming or stopping an unattached session must not start a bridge task.
            if !matches!(request, Request::Ensure { .. }) {
                return;
            }
            let (tx, rx) = mpsc::unbounded_channel();
            tokio::spawn(run(rx));
            *state = ManagerState::Running(tx);
        }
        if let ManagerState::Running(tx) = &*state {
            let _ = tx.send(request);
        }
    }

    pub(super) fn ensure_attached(&self, session_id: &str, binary: &Path, cwd: &Path, title: &str) {
        self.send(Request::Ensure {
            session_id: session_id.into(),
            binary: binary.into(),
            cwd: cwd.into(),
            title: title.into(),
        });
    }

    pub(super) fn rename(&self, session_id: &str, title: &str) {
        self.send(Request::Rename {
            session_id: session_id.into(),
            title: title.into(),
        });
    }

    pub(super) async fn stop(&self, session_id: &str) {
        let (done, wait) = oneshot::channel();
        self.send(Request::Stop {
            session_id: session_id.into(),
            done,
        });
        let _ = wait.await;
    }

    pub(super) async fn stop_all(&self) {
        let wait = {
            let (done, wait) = oneshot::channel();
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let ManagerState::Running(tx) = std::mem::replace(&mut *state, ManagerState::Stopped)
            {
                let _ = tx.send(Request::Shutdown(done));
            }
            wait
        };
        let _ = wait.await;
    }
}

pub(super) fn enabled(disable: Option<&str>, base_url: Option<&str>) -> bool {
    let disabled = disable.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    });
    let official = base_url.is_none_or(|url| {
        matches!(
            url.trim().trim_end_matches('/'),
            "" | "https://api.anthropic.com" | "https://api.anthropic.com/v1"
        )
    });
    !disabled && official
}

async fn run(mut rx: mpsc::UnboundedReceiver<Request>) {
    let mut bridges = HashMap::new();
    while let Some(request) = rx.recv().await {
        match request {
            Request::Ensure {
                session_id,
                binary,
                cwd,
                title,
            } => {
                ensure_attached(&mut bridges, session_id, binary, cwd, title).await;
            }
            Request::Rename { session_id, title } => {
                if let Some(Bridge::Running { binary, cwd, .. }) = bridges.get(&session_id) {
                    let (binary, cwd) = (binary.clone(), cwd.clone());
                    ensure_attached(&mut bridges, session_id, binary, cwd, title).await;
                }
            }
            Request::Stop { session_id, done } => {
                if let Some(Bridge::Running { child, .. }) = bridges.remove(&session_id) {
                    terminate(child).await;
                }
                let _ = done.send(());
            }
            Request::Shutdown(done) => {
                stop_all(bridges).await;
                let _ = done.send(());
                return;
            }
        }
    }
    stop_all(bridges).await;
}

async fn ensure_attached(
    bridges: &mut HashMap<String, Bridge>,
    session_id: String,
    binary: PathBuf,
    cwd: PathBuf,
    title: String,
) {
    match bridges.get_mut(&session_id) {
        Some(Bridge::Running {
            child,
            title: current,
            ..
        }) => match child.try_wait() {
            Ok(None) if *current == title => return,
            Ok(None) => {}
            // Even a successful early exit gets a cooldown: no exit can cause a spawn loop.
            _ => {
                bridges.insert(session_id, Bridge::Backoff(Instant::now() + RETRY_DELAY));
                return;
            }
        },
        Some(Bridge::Backoff(retry_at)) if Instant::now() < *retry_at => return,
        _ => {}
    }
    if let Some(Bridge::Running { child, .. }) = bridges.remove(&session_id) {
        terminate(child).await;
    }
    let bridge = if binary.is_file() {
        let mut cmd = Command::new(&binary);
        platform::apply_no_window(&mut cmd);
        match cmd
            .args([
                "remote-control",
                "--session-id",
                &session_id,
                "--name",
                &title,
            ])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => Bridge::Running {
                child,
                binary,
                cwd,
                title,
            },
            Err(_) => Bridge::Backoff(Instant::now() + RETRY_DELAY),
        }
    } else {
        Bridge::Backoff(Instant::now() + RETRY_DELAY)
    };
    bridges.insert(session_id, bridge);
}

async fn terminate(mut child: Child) {
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // The owned, unreaped Child keeps this PID from being reused before the signal.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    if tokio::time::timeout(STOP_TIMEOUT, child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
}

async fn stop_all(bridges: HashMap<String, Bridge>) {
    let mut stops = tokio::task::JoinSet::new();
    for bridge in bridges.into_values() {
        if let Bridge::Running { child, .. } = bridge {
            stops.spawn(terminate(child));
        }
    }
    while stops.join_next().await.is_some() {}
}

impl ProcessManager {
    pub(super) fn attach_claude_remote_control(
        &self,
        session_id: &str,
        binary: &Path,
        cwd: Option<&str>,
        expected_pid: Option<u32>,
    ) {
        if !self.remote_control.enabled {
            return;
        }
        // Order attachment with rename and cancellation, including a stopped launch.
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if expected_pid.is_some_and(|pid| {
            !state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == pid)
        }) {
            return;
        }
        let metadata = MetadataStore::load(&self.home);
        let entry = metadata.get(session_id);
        if ArchiveStore::load(&self.home).is_archived(session_id)
            || entry.is_some_and(|e| {
                e.archived == Some(true) || e.agent.is_some_and(|a| a != AgentKind::Claude)
            })
        {
            return;
        }
        let cwd = cwd
            .filter(|dir| !dir.trim().is_empty())
            .or_else(|| entry.and_then(|e| e.cwd.as_deref()))
            .map(Path::new)
            .unwrap_or(&self.home);
        let title = entry.and_then(|e| e.title.as_deref()).unwrap_or(session_id);
        self.remote_control
            .ensure_attached(session_id, binary, cwd, title);
    }
}

#[cfg(all(test, unix))]
#[path = "remote_control_tests.rs"]
mod tests;
