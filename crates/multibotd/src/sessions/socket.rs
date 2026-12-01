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

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Request {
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
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub(crate) enum Reply {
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
    tokio::time::timeout(Duration::from_secs(5), async {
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
            let slots = Arc::new(tokio::sync::Semaphore::new(4));
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let router = router.clone();
                tokio::spawn(async move {
                    let _slot = slot;
                    let _ = tokio::time::timeout(Duration::from_secs(15), async {
                        let (reader, mut writer) = stream.into_split();
                        let mut line = Vec::new();
                        BufReader::new(reader)
                            .take(MAX_REQUEST_BYTES + 1)
                            .read_until(b'\n', &mut line)
                            .await?;
                        ensure!(line.len() as u64 <= MAX_REQUEST_BYTES, "Request too large");
                        let result: Result<Reply> = async {
                            match serde_json::from_slice::<Request>(&line)? {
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
                                } => {
                                    let detail = if let Some(depth) = depth {
                                        let sessions = router.list().await?;
                                        router
                                            .deliver(
                                                &from,
                                                resolve(
                                                    &sessions,
                                                    &target,
                                                    &providers::MetadataStore::load(&router.home),
                                                )?,
                                                &text,
                                                depth,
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
            match rpc(&path, &Request::List).await {
                Ok(Reply::List { owned, .. }) if owned.contains(session_id) => {
                    return Ok(Some(path));
                }
                Ok(Reply::List { .. }) => {}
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
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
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
                .forward_to_owner("sender", "unknown", "hello", 1)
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
                .forward_to_owner("sender", "unknown", "hello", 1)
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
