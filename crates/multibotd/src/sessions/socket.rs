use super::*;
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
};

const MAX_WIRE_BYTES: u64 = 512 * 1024;
const MAX_REQUEST_BYTES: u64 = MAX_WIRE_BYTES;
/// Ceiling on one request handler. A wave of finishing workers queues behind the daemon's single
/// disk worker (~1.7s per session scan), so the ceiling has to outlast the whole queue.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
/// Connections handled at once. Four dropped the fifth ping of a simultaneous worker wave.
const MAX_CONCURRENT_REQUESTS: usize = 16;
/// Accepted connections allowed to wait for a slot; keeps RSS bounded under a flood.
const MAX_QUEUED_CONNECTIONS: usize = 64;
/// How long an accepted connection waits for a free slot before it is refused.
const SLOT_WAIT: Duration = Duration::from_secs(5);

/// How long a client waits for each reply.
///
/// The discovery-backed requests scan sessions and queue behind one another on the daemon, so
/// their wait sits above the server's own handler ceiling: a client must never give up on work
/// the daemon is still finishing.
fn rpc_timeout(request: &Request) -> Duration {
    match request {
        Request::List | Request::Send { .. } => Duration::from_secs(50),
        _ => Duration::from_secs(5),
    }
}

/// Reserves a handler slot for one accepted connection, waiting briefly instead of dropping it.
async fn reserve_slot(
    slots: &Arc<tokio::sync::Semaphore>,
    queued: &Arc<tokio::sync::Semaphore>,
) -> Option<(tokio::sync::OwnedSemaphorePermit, tokio::sync::OwnedSemaphorePermit)> {
    let queued_permit = queued.clone().try_acquire_owned().ok()?;
    let slot = tokio::time::timeout(SLOT_WAIT, slots.clone().acquire_owned())
        .await
        .ok()?
        .ok()?;
    Some((slot, queued_permit))
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Request {
    Owned,
    List,
    UserSend {
        session_id: String,
        agent: AgentKind,
        text: String,
        cwd: Option<String>,
        options: Option<multibot_proto::SessionOptions>,
        client_request_id: Option<String>,
    },
    Steer {
        session_id: String,
        agent: AgentKind,
        text: String,
        cwd: Option<String>,
        options: Option<multibot_proto::SessionOptions>,
    },
    Interrupt {
        session_id: String,
    },
    ForceSendQueued {
        session_id: String,
        prompt_id: String,
    },
    CancelQueued {
        session_id: String,
        prompt_id: String,
    },
    ArchiveStop {
        session_id: String,
    },
    Send {
        from: String,
        target: String,
        text: String,
        #[serde(default)]
        depth: Option<u8>,
        /// A human typed this mention in Desktop or Android: the receiving daemon opens a
        /// fresh chain at depth 1 instead of stacking on its target. Defaults to an
        /// automated agent-to-agent send so older peers stay wire-compatible.
        #[serde(default)]
        from_user: bool,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub(crate) enum Reply {
    Owned {
        owned: HashSet<String>,
    },
    List {
        sessions: Vec<SessionSummary>,
        owned: HashSet<String>,
    },
    PromptAccepted {
        detail: String,
        queue_id: Option<String>,
    },
    PromptStatus {
        id: String,
        status: String,
        detail: String,
    },
    InterruptResult {
        ok: bool,
        detail: String,
    },
    QueuedCancelled {
        cancelled: bool,
    },
    Stopped,
    Sent {
        detail: String,
    },
    Error {
        message: String,
    },
}

pub(crate) struct SocketGuard(PathBuf);
impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn root(home: &Path) -> PathBuf {
    home.join(".multibot/sessions")
}

fn paths(home: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(root(home))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "sock"))
        .collect();
    paths.sort();
    paths
}

async fn connect(path: &Path) -> std::io::Result<UnixStream> {
    if let Some(pid) = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.parse::<libc::pid_t>().ok())
        .filter(|pid| *pid > 0)
        && unsafe { libc::kill(pid, 0) } == -1
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    {
        let _ = std::fs::remove_file(path);
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    let result = UnixStream::connect(path).await;
    if let Err(error) = &result
        && matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
        )
    {
        let _ = std::fs::remove_file(path);
    }
    result
}

#[derive(Debug)]
struct StaleSocket(std::io::Error);
impl std::fmt::Display for StaleSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for StaleSocket {}

async fn rpc(path: &Path, request: &Request) -> Result<Reply> {
    let timeout = rpc_timeout(request);
    tokio::time::timeout(timeout, async {
        let mut stream = connect(path).await.map_err(|e| {
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            ) {
                anyhow::Error::new(StaleSocket(e))
            } else {
                anyhow::Error::new(e)
            }
        })?;
        let mut wire = serde_json::to_vec(request)?;
        wire.push(b'\n');
        ensure!(wire.len() as u64 <= MAX_REQUEST_BYTES, "Request too large");
        stream.write_all(&wire).await?;
        let mut line = Vec::new();
        BufReader::new(stream)
            .take(MAX_WIRE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .await?;
        ensure!(line.len() as u64 <= MAX_WIRE_BYTES, "Response too large");
        Ok(serde_json::from_slice(&line)?)
    })
    .await
    .context("Session socket timed out")?
}

impl Sessions {
    pub(crate) async fn listen(&self) -> Result<SocketGuard> {
        for directory in [self.home.join(".multibot"), root(&self.home)] {
            match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure!(
                        std::fs::symlink_metadata(&directory)?.is_dir(),
                        "Session socket directory is redirected"
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        std::fs::set_permissions(root(&self.home), std::fs::Permissions::from_mode(0o700))?;
        for path in paths(&self.home) {
            let _ = tokio::time::timeout(Duration::from_millis(100), connect(&path)).await;
        }
        let path = root(&self.home).join(format!("{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let router = self.clone();
        tokio::spawn(async move {
            let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS));
            let queued = Arc::new(tokio::sync::Semaphore::new(MAX_QUEUED_CONNECTIONS));
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let (slots, queued, router) = (slots.clone(), queued.clone(), router.clone());
                // Accepting never blocks and never drops a live burst: each connection waits for
                // its slot in its own task, and the queue permit keeps that bounded.
                tokio::spawn(async move {
                    let Some((_slot, _queued)) = reserve_slot(&slots, &queued).await else {
                        return;
                    };
                    let _ = tokio::time::timeout(REQUEST_TIMEOUT, async {
                        let (reader, mut writer) = stream.into_split();
                        let mut line = Vec::new();
                        BufReader::new(reader)
                            .take(MAX_REQUEST_BYTES + 1)
                            .read_until(b'\n', &mut line)
                            .await?;
                        ensure!(line.len() as u64 <= MAX_REQUEST_BYTES, "Request too large");
                        let result: Result<Reply> = async {
                            match serde_json::from_slice::<Request>(&line)? {
                                Request::Owned => Ok(Reply::Owned {
                                    owned: router.manager.connected_session_ids(),
                                }),
                                Request::List => Ok(Reply::List {
                                    sessions: router.list().await?,
                                    owned: router.manager.connected_session_ids(),
                                }),
                                Request::UserSend {
                                    session_id,
                                    agent,
                                    text,
                                    cwd,
                                    options,
                                    client_request_id: _,
                                } => {
                                    router.user_turn(&session_id);
                                    let (detail, queue_id) = router
                                        .manager
                                        .send_prompt(
                                            &session_id,
                                            agent,
                                            cwd.as_deref(),
                                            &text,
                                            options,
                                            None,
                                        )
                                        .await?;
                                    Ok(Reply::PromptAccepted { detail, queue_id })
                                }
                                Request::Steer {
                                    session_id,
                                    agent,
                                    text,
                                    cwd,
                                    options,
                                } => {
                                    router.user_turn(&session_id);
                                    let multibot_proto::ServerEvent::PromptStatus {
                                        message_id: id,
                                        status,
                                        detail,
                                        ..
                                    } = router
                                        .manager
                                        .steer_session(session_id, agent, cwd, text, options)
                                        .await
                                    else {
                                        unreachable!()
                                    };
                                    Ok(Reply::PromptStatus { id, status, detail })
                                }
                                Request::Interrupt { session_id } => {
                                    let multibot_proto::ServerEvent::SessionInterrupted {
                                        ok,
                                        detail,
                                        ..
                                    } = router
                                        .manager
                                        .interrupt_session(session_id, AgentKind::Claude)
                                        .await
                                    else {
                                        unreachable!()
                                    };
                                    Ok(Reply::InterruptResult { ok, detail })
                                }
                                Request::ForceSendQueued {
                                    session_id,
                                    prompt_id,
                                } => {
                                    router.user_turn(&session_id);
                                    let multibot_proto::ServerEvent::PromptStatus {
                                        message_id: id,
                                        status,
                                        detail,
                                        ..
                                    } = router
                                        .manager
                                        .force_send_queued_prompt(session_id, prompt_id)
                                        .await
                                    else {
                                        unreachable!()
                                    };
                                    Ok(Reply::PromptStatus { id, status, detail })
                                }
                                Request::CancelQueued {
                                    session_id,
                                    prompt_id,
                                } => {
                                    let multibot_proto::ServerEvent::PromptStatus {
                                        status, ..
                                    } = router.manager.cancel_queued_prompt(session_id, prompt_id)
                                    else {
                                        unreachable!()
                                    };
                                    Ok(Reply::QueuedCancelled {
                                        cancelled: status == "cancelled",
                                    })
                                }
                                Request::ArchiveStop { session_id } => {
                                    router.manager.stop_session(&session_id).await;
                                    Ok(Reply::Stopped)
                                }
                                Request::Send {
                                    from,
                                    target,
                                    text,
                                    depth,
                                    from_user,
                                } => {
                                    let detail = if let Some(depth) = depth {
                                        let sessions = router.list().await?;
                                        let target = resolve(
                                            &sessions,
                                            &target,
                                            &providers::MetadataStore::load(&router.home),
                                        )?;
                                        router
                                            .deliver_with_sessions(
                                                &from, target, &text, depth, from_user,
                                                &sessions,
                                            )
                                            .await?
                                    } else {
                                        router.send(&from, &target, &text).await?
                                    };
                                    Ok(Reply::Sent { detail })
                                }
                            }
                        }
                        .await;
                        let reply = result.unwrap_or_else(|e| Reply::Error {
                            message: e.to_string(),
                        });
                        let mut wire = serde_json::to_vec(&reply)?;
                        ensure!(wire.len() as u64 <= MAX_WIRE_BYTES, "Response too large");
                        wire.push(b'\n');
                        writer.write_all(&wire).await?;
                        Ok::<_, anyhow::Error>(())
                    })
                    .await;
                });
            }
        });
        Ok(SocketGuard(path))
    }

    async fn owner_socket(&self, session_id: &str) -> Result<Option<PathBuf>> {
        let own = root(&self.home).join(format!("{}.sock", std::process::id()));
        let mut failure = None;
        for path in paths(&self.home).into_iter().filter(|p| p != &own) {
            let reply = match rpc(&path, &Request::Owned).await {
                // Older daemons reject the new operation; only they need discovery.
                Ok(Reply::Error { .. }) => rpc(&path, &Request::List).await,
                Err(e) if e.is::<serde_json::Error>() => rpc(&path, &Request::List).await,
                reply => reply,
            };
            match reply {
                Ok(Reply::Owned { owned } | Reply::List { owned, .. }) => {
                    if owned.contains(session_id) {
                        return Ok(Some(path));
                    }
                }
                Err(e) if e.is::<StaleSocket>() => {}
                Err(e) => {
                    failure = Some(e.context(format!(
                        "Cannot determine session owner at {}",
                        path.display()
                    )))
                }
                Ok(_) => {
                    failure = Some(anyhow::anyhow!(
                        "Unexpected session ownership response from {}",
                        path.display()
                    ))
                }
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }

    pub(crate) async fn forward_user_operation(
        &self,
        session_id: &str,
        request: Request,
    ) -> Result<Option<Reply>> {
        if self.manager.connected_session_ids().contains(session_id) {
            return Ok(None);
        }
        let Some(path) = self.owner_socket(session_id).await? else {
            return Ok(None);
        };
        match rpc(&path, &request).await? {
            Reply::Error { message } => bail!(message),
            reply => Ok(Some(reply)),
        }
    }

    pub(super) async fn forward_to_owner(
        &self,
        from: &str,
        target: &str,
        text: &str,
        depth: u8,
        from_user: bool,
    ) -> Result<Option<String>> {
        if self.manager.connected_session_ids().contains(target) {
            return Ok(None);
        }
        let Some(path) = self.owner_socket(target).await? else {
            return Ok(None);
        };
        match rpc(
            &path,
            &Request::Send {
                from: from.into(),
                target: target.into(),
                text: text.into(),
                depth: Some(depth),
                from_user,
            },
        )
        .await?
        {
            Reply::Sent { detail } => Ok(Some(detail)),
            Reply::Error { message } => bail!(message),
            _ => bail!("Unexpected session response"),
        }
    }
}

pub(crate) fn cli(args: &[String]) -> Result<()> {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "multibotd sessions list [--json]\nmultibotd sessions send <target-name-or-id> <message> [--from <sender>]"
        );
        return Ok(());
    }
    let home = dirs::home_dir().context("No home directory")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut servers = Vec::new();
            let mut sessions = HashMap::new();
            for path in paths(&home) {
                if let Ok(Reply::List {
                    sessions: list,
                    owned,
                }) = rpc(&path, &Request::List).await
                {
                    for session in list {
                        if owned.contains(&session.id) {
                            sessions.insert(session.id.clone(), session);
                        } else {
                            sessions.entry(session.id.clone()).or_insert(session);
                        }
                    }
                    servers.push((path, owned));
                }
            }
            ensure!(
                !servers.is_empty(),
                "No running multibotd session socket; connect Multibot first"
            );
            let mut sessions: Vec<_> = sessions.into_values().collect();
            sessions.sort_by(|a, b| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
            match args[0].as_str() {
                "list" => {
                    ensure!(
                        args.len() == 1 || (args.len() == 2 && args[1] == "--json"),
                        "Usage: sessions list [--json]"
                    );
                    let stdout = std::io::stdout();
                    let mut out = stdout.lock();
                    if args.len() == 2 {
                        serde_json::to_writer(&mut out, &sessions)?;
                        writeln!(out)?;
                    } else {
                        for s in sessions {
                            writeln!(
                                out,
                                "{}\t{}\t{}\t{}\t{}",
                                s.title,
                                s.id,
                                s.agent.label(),
                                s.cwd.as_deref().unwrap_or(""),
                                if s.working { "working" } else { "idle" }
                            )?;
                        }
                    }
                }
                "send" => {
                    ensure!(
                        args.len() == 3 || (args.len() == 5 && args[3] == "--from"),
                        "Usage: sessions send <target> <message> [--from <sender>]"
                    );
                    let from = if args.len() == 5 {
                        args[4].clone()
                    } else {
                        std::env::var("MULTIBOT_SESSION_ID").unwrap_or_else(|_| "CLI".into())
                    };
                    let metadata = providers::MetadataStore::load(&home);
                    let from = if sessions.iter().any(|s| {
                        s.id == from
                            || s.title.eq_ignore_ascii_case(&from)
                            || metadata
                                .get(&s.id)
                                .and_then(|m| m.native_session_id.as_deref())
                                == Some(from.as_str())
                    }) {
                        resolve(&sessions, &from, &metadata)?.id.clone()
                    } else {
                        from
                    };
                    let target = resolve(&sessions, &args[1], &metadata)?;
                    // The sender's daemon owns the inherited depth, even when the target is elsewhere.
                    let server = servers
                        .iter()
                        .find(|(_, ids)| ids.contains(&from))
                        .or_else(|| servers.iter().find(|(_, ids)| ids.contains(&target.id)))
                        .unwrap_or(&servers[0]);
                    match rpc(
                        &server.0,
                        &Request::Send {
                            from,
                            target: target.id.clone(),
                            text: args[2].clone(),
                            depth: None,
                            from_user: false,
                        },
                    )
                    .await?
                    {
                        Reply::Sent { detail } => println!("{detail}"),
                        Reply::Error { message } => bail!(message),
                        _ => bail!("Unexpected session response"),
                    }
                }
                _ => bail!("Unknown sessions command; use --help"),
            }
            Ok(())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send_request() -> Request {
        Request::Send {
            from: "first".into(),
            target: "second".into(),
            text: "ping".into(),
            depth: None,
            from_user: false,
        }
    }

    #[test]
    fn discovery_clients_outwait_the_server_handler_that_serves_them() {
        for request in [send_request(), Request::List] {
            assert!(rpc_timeout(&request) >= Duration::from_secs(15));
            assert!(
                rpc_timeout(&request) > REQUEST_TIMEOUT,
                "a client must never abandon work the daemon is still finishing"
            );
        }
        // Ownership probes stay fast so a stale peer cannot stall a send.
        assert_eq!(rpc_timeout(&Request::Owned), Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_full_burst_of_connections_queues_for_a_slot_instead_of_being_dropped() {
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS));
        let queued = Arc::new(tokio::sync::Semaphore::new(MAX_QUEUED_CONNECTIONS));
        let mut held: Vec<_> = (0..MAX_CONCURRENT_REQUESTS)
            .map(|_| slots.clone().try_acquire_owned().unwrap())
            .collect();
        let mut waiting = Box::pin(reserve_slot(&slots, &queued));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), waiting.as_mut())
                .await
                .is_err(),
            "a connection with no free slot must wait, not fail"
        );
        drop(held.pop());
        let admitted = tokio::time::timeout(Duration::from_secs(1), waiting.as_mut())
            .await
            .expect("a freed slot must go to the waiting connection");
        assert!(admitted.is_some());
    }

    #[tokio::test]
    async fn a_flood_past_the_queue_cap_is_refused_instead_of_growing() {
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_REQUESTS));
        let queued = Arc::new(tokio::sync::Semaphore::new(MAX_QUEUED_CONNECTIONS));
        let _held: Vec<_> = (0..MAX_QUEUED_CONNECTIONS)
            .map(|_| queued.clone().try_acquire_owned().unwrap())
            .collect();
        assert!(reserve_slot(&slots, &queued).await.is_none());
    }

    #[tokio::test]
    async fn eight_simultaneous_connections_all_get_a_reply() {
        let home = std::env::temp_dir().join(format!(
            "multibot-socket-burst-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let queues = home.join(".multibot/queues");
        std::fs::create_dir_all(&queues).unwrap();
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, _jobs) = std::sync::mpsc::channel();
        let router = Sessions::new(home.clone(), ProcessManager::new(home.clone(), out), disk);
        let guard = router.listen().await.unwrap();
        let burst: Vec<_> = (0..8)
            .map(|_| {
                let path = guard.0.clone();
                tokio::spawn(async move { rpc(&path, &Request::Owned).await })
            })
            .collect();
        for reply in burst {
            let reply = reply.await.unwrap().expect("no burst connection may be dropped");
            assert!(matches!(reply, Reply::Owned { .. }));
        }
        drop(guard);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn owned_reply_matches_connected_sessions_without_discovery() {
        let home =
            std::env::temp_dir().join(format!("multibot-socket-owned-{}", std::process::id()));
        let queues = home.join(".multibot/queues");
        std::fs::create_dir_all(&queues).unwrap();
        for session_id in ["first", "second"] {
            std::fs::write(
                queues.join(format!("{session_id}.json")),
                serde_json::to_vec(&serde_json::json!({
                    "session_id": session_id,
                    "prompts": [{
                        "message_id": "queued",
                        "agent": "claude",
                        "cwd": null,
                        "text": "waiting",
                        "options": null
                    }]
                }))
                .unwrap(),
            )
            .unwrap();
        }
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, jobs) = std::sync::mpsc::channel();
        let manager = ProcessManager::new(home.clone(), out);
        let expected = HashSet::from(["first".to_owned(), "second".to_owned()]);
        assert_eq!(manager.connected_session_ids(), expected);
        let router = Sessions::new(home.clone(), manager, disk);
        let guard = router.listen().await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(1), rpc(&guard.0, &Request::Owned))
            .await
            .expect("ownership must not wait for the disk worker")
            .unwrap();
        let Reply::Owned { owned } = reply else {
            panic!("expected an ownership reply");
        };
        assert_eq!(owned, expected);
        assert!(matches!(
            jobs.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        drop(guard);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn owner_socket_probes_owned_first_and_falls_back_for_legacy_peers() {
        for mode in ["modern", "not-owner", "legacy-error", "legacy-invalid"] {
            let home =
                std::env::temp_dir().join(format!("multibot-owner-{mode}-{}", std::process::id()));
            std::fs::create_dir_all(root(&home)).unwrap();
            let path = root(&home).join("peer.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let peer = tokio::spawn(async move {
                let legacy = mode.starts_with("legacy");
                for op in if legacy {
                    vec!["owned", "list"]
                } else {
                    vec!["owned"]
                } {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut line = String::new();
                    BufReader::new(&mut stream)
                        .read_line(&mut line)
                        .await
                        .unwrap();
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(request["op"], op);
                    let reply = match (mode, op) {
                        ("legacy-error", "owned") => {
                            serde_json::json!({"result": "error", "message": "unknown variant `owned`"})
                        }
                        ("legacy-invalid", "owned") => {
                            serde_json::json!({"result": "unsupported"})
                        }
                        (_, "list") => {
                            serde_json::json!({"result": "list", "sessions": [], "owned": ["target"]})
                        }
                        ("not-owner", _) => {
                            serde_json::json!({"result": "owned", "owned": ["other"]})
                        }
                        _ => serde_json::json!({"result": "owned", "owned": ["target"]}),
                    };
                    stream
                        .write_all(format!("{reply}\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
            let (out, _) = tokio::sync::mpsc::unbounded_channel();
            let (disk, _) = std::sync::mpsc::channel();
            let router = Sessions::new(home.clone(), ProcessManager::new(home.clone(), out), disk);
            let owner = tokio::time::timeout(Duration::from_secs(2), router.owner_socket("target"))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(owner, (mode != "not-owner").then_some(path));
            peer.await.unwrap();
            std::fs::remove_dir_all(home).unwrap();
        }
    }

    #[tokio::test]
    async fn owner_socket_skips_dead_pid_without_waiting_for_socket() {
        let home = std::env::temp_dir().join(format!("multibot-owner-dead-{}", std::process::id()));
        std::fs::create_dir_all(root(&home)).unwrap();
        let pid = i32::MAX;
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        let path = root(&home).join(format!("{pid}.sock"));
        // Even a connectable leftover must not wait for a reply from a dead owner.
        let listener = UnixListener::bind(&path).unwrap();
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, _) = std::sync::mpsc::channel();
        let router = Sessions::new(home.clone(), ProcessManager::new(home.clone(), out), disk);
        let owner = tokio::time::timeout(Duration::from_secs(1), router.owner_socket("unknown"))
            .await
            .expect("dead PID sockets must be skipped before connecting")
            .unwrap();
        assert!(owner.is_none());
        assert!(!path.exists());
        drop(listener);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn ownership_probe_fails_closed_on_live_eof_but_skips_stale_sockets() {
        let home = std::env::temp_dir().join(format!(
            "multibot-socket-fail-closed-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(root(&home)).unwrap();
        let path = root(&home).join("peer.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let peer = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut line = String::new();
                BufReader::new(&mut stream)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                drop(stream);
            }
        });
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, _) = std::sync::mpsc::channel();
        let router = Sessions::new(home.clone(), ProcessManager::new(home.clone(), out), disk);
        assert!(
            router
                .forward_user_operation(
                    "unknown",
                    Request::Interrupt {
                        session_id: "unknown".into()
                    }
                )
                .await
                .is_err()
        );
        assert!(
            router
                .forward_to_owner("sender", "unknown", "hello", 1, false)
                .await
                .is_err()
        );
        peer.await.unwrap();
        assert!(
            path.exists(),
            "a live transport failure must not unlink the socket"
        );
        assert!(
            router
                .forward_user_operation(
                    "unknown",
                    Request::Interrupt {
                        session_id: "unknown".into()
                    }
                )
                .await
                .unwrap()
                .is_none()
        );
        assert!(!path.exists(), "a refused socket must be unlinked");
        drop(UnixListener::bind(&path).unwrap());
        assert!(
            router
                .forward_to_owner("sender", "unknown", "hello", 1, false)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!path.exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn session_socket_scan_prunes_stale_sockets_and_guard_removes_own() {
        let home =
            std::env::temp_dir().join(format!("multibot-socket-prune-{}", std::process::id()));
        std::fs::create_dir_all(root(&home)).unwrap();
        // Refused connections are stale even if the filename's PID is still alive.
        let stale = root(&home).join(format!("{}.sock", std::process::id()));
        drop(UnixListener::bind(&stale).unwrap());
        for pid in 1..=130 {
            let path = root(&home).join(format!("dead-{pid}.sock"));
            drop(UnixListener::bind(path).unwrap());
        }
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, _) = std::sync::mpsc::channel();
        let router = Sessions::new(home.clone(), ProcessManager::new(home.clone(), out), disk);
        let guard = router.listen().await.unwrap();
        assert!(stale.exists());
        assert_eq!(paths(&home).len(), 1);
        let dead = root(&home).join("2147483647.sock");
        drop(UnixListener::bind(&dead).unwrap());
        assert!(rpc(&dead, &Request::List).await.is_err());
        assert!(!dead.exists());
        let live = connect(&stale).await.unwrap();
        assert!(stale.exists());
        drop(live);
        drop(guard);
        assert!(!stale.exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}
