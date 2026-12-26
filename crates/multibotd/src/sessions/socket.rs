use super::*;
use crate::peers::{PeerRegistry, PeerRpcReply, PeerRpcRequest, TargetScope, call_peer};
use multibot_proto::PeerHost;
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io::{BufRead, Read, Write},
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

/// How long a listing may wait on one peer, and a forwarded send.
const PEER_LIST_TIMEOUT: Duration = Duration::from_secs(8);
const PEER_SEND_TIMEOUT: Duration = Duration::from_secs(55);

/// How long a scan keeps looking for the session socket of a hub it just started.
const HUB_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(3);
const HUB_DISCOVERY_POLL: Duration = Duration::from_millis(50);

/// How long a client waits for each reply.
///
/// The discovery-backed requests scan sessions and queue behind one another on the daemon, so
/// their wait sits above the server's own handler ceiling: a client must never give up on work
/// the daemon is still finishing.
fn rpc_timeout(request: &Request) -> Duration {
    match request {
        Request::List | Request::Send { .. } | Request::Restart { .. } => Duration::from_secs(50),
        Request::RoomTurn { .. } | Request::RoomReply { .. } => Duration::from_secs(50),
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
    Restart {
        target: String,
        #[serde(default)]
        handover_note: Option<String>,
    },
    /// The depth one send would inherit. A peer send asks this first so the 4-hop limit followed
    /// the conversation across hosts instead of resetting at the SSH boundary.
    NextDepth {
        from: String,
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
    /// Runs one room turn here, for a room another VPS owns.
    RoomTurn {
        turn: crate::rooms::RoomTurn,
        target_session_id: String,
        prompt: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    /// Posts one finished room reply into the room this host owns.
    RoomReply {
        turn: crate::rooms::RoomTurn,
        text: String,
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
    Restarted {
        session_id: String,
        agent: AgentKind,
        detail: String,
    },
    Sent {
        detail: String,
    },
    Depth {
        depth: u8,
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

/// A socket that refused or vanished, which means the daemon behind it retired since the scan.
fn is_stale_socket_err(error: &anyhow::Error) -> bool {
    error.downcast_ref::<StaleSocket>().is_some()
}

/// Only an explicit opt-out keeps the CLI from starting a hub of its own.
fn hub_spawn_disabled() -> bool {
    std::env::var("MULTIBOT_DISABLE_HUB").as_deref() == Ok("1")
}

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
                                Request::Restart {
                                    target,
                                    handover_note,
                                } => {
                                    let (session_id, agent, detail) =
                                        router.restart(&target, handover_note).await?;
                                    Ok(Reply::Restarted {
                                        session_id,
                                        agent,
                                        detail,
                                    })
                                }
                                Request::NextDepth { from } => Ok(Reply::Depth {
                                    depth: router.start_depth(&from, false)?,
                                }),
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
                                Request::RoomTurn {
                                    turn,
                                    target_session_id,
                                    prompt,
                                    cwd,
                                } => {
                                    // The bare session id on this host, never a `<host>:<id>` pair.
                                    ensure!(
                                        crate::rooms::valid_id(&target_session_id),
                                        "Invalid room turn target"
                                    );
                                    router
                                        .manager
                                        .send_room_prompt_for_session(
                                            &target_session_id,
                                            turn,
                                            cwd.as_deref(),
                                            &prompt,
                                        )
                                        .await?;
                                    Ok(Reply::Sent {
                                        detail: "room turn accepted".into(),
                                    })
                                }
                                Request::RoomReply { turn, text } => {
                                    router.manager.complete_room_reply(&turn, &text)?;
                                    Ok(Reply::Sent {
                                        detail: "room reply posted".into(),
                                    })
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

    /// Whether another daemon on this host holds the session open.
    pub(crate) async fn is_owned_elsewhere(&self, session_id: &str) -> Result<bool> {
        if self.manager.connected_session_ids().contains(session_id) {
            return Ok(false);
        }
        Ok(self.owner_socket(session_id).await?.is_some())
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

/// Local sessions and the sockets that hold them, read in one pass.
struct Local {
    sessions: Vec<SessionSummary>,
    servers: Vec<(PathBuf, HashSet<String>)>,
}

impl Local {
    /// Reads every local daemon socket once. A host that runs no chat is a legal, empty result.
    async fn scan(home: &Path) -> Self {
        let mut servers = Vec::new();
        let mut sessions = HashMap::new();
        for path in paths(home) {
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
        let mut sessions: Vec<_> = sessions.into_values().collect();
        sessions.sort_by(|a, b| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
        Self { sessions, servers }
    }

    /// The daemon any local socket answers on, for work that is not tied to one session.
    fn any_server(&self) -> Option<&PathBuf> {
        self.servers.first().map(|(path, _)| path)
    }

    /// The daemon that holds the sender, else the target's, else the first one answering.
    fn server_for(&self, from: &str, target: &str) -> Option<&PathBuf> {
        self.servers
            .iter()
            .find(|(_, owned)| owned.contains(from))
            .or_else(|| self.servers.iter().find(|(_, owned)| owned.contains(target)))
            .or_else(|| self.servers.first())
            .map(|(path, _)| path)
    }

    async fn next_depth(&self, home: &Path, from: &str) -> Result<u8> {
        match self.depth_request(from).await {
            // The hub retired between the scan and this request: rediscover, which starts a fresh
            // hub when the old one just left, then ask once more.
            Err(error) if is_stale_socket_err(&error) => {
                discover_local_servers(home).await?.depth_request(from).await
            }
            result => result,
        }
    }

    async fn depth_request(&self, from: &str) -> Result<u8> {
        // Any daemon answers: the depth chain is keyed by the sender handle, not by ownership.
        let path = self
            .server_for(from, from)
            .context("No running multibotd session socket; connect Multibot first")?;
        match rpc(
            path,
            &Request::NextDepth {
                from: from.to_string(),
            },
        )
        .await?
        {
            Reply::Depth { depth } => Ok(depth),
            Reply::Error { message } => bail!(message),
            _ => bail!("Unexpected session response"),
        }
    }
}

/// Local sessions and their sockets, starting a detached hub when this host runs none.
///
/// A wakeup arrives exactly when nothing is connected: an agent-loop timer fires, a background
/// worker finishes, or a peer VPS forwards a message while every laptop and phone is off. Without
/// a hub there is no session socket to deliver to, so the first wakeup would be dropped. Only an
/// empty host pays for the start, and `MULTIBOT_DISABLE_HUB=1` keeps the instant error.
async fn discover_local_servers(home: &Path) -> Result<Local> {
    let local = Local::scan(home).await;
    if !local.servers.is_empty() || hub_spawn_disabled() {
        return Ok(local);
    }
    tokio::task::spawn_blocking(crate::hub::ensure_running).await??;
    let deadline = Instant::now() + HUB_DISCOVERY_TIMEOUT;
    loop {
        let local = Local::scan(home).await;
        if !local.servers.is_empty() || Instant::now() >= deadline {
            return Ok(local);
        }
        tokio::time::sleep(HUB_DISCOVERY_POLL).await;
    }
}

/// Sends one local message and reports the daemon's detail line.
async fn send_local_once(
    local: &Local,
    from: &str,
    target: &str,
    text: &str,
    depth: Option<u8>,
    from_user: bool,
) -> Result<String> {
    let server = local
        .server_for(from, target)
        .context("No running multibotd session socket; connect Multibot first")?;
    match rpc(
        server,
        &Request::Send {
            from: from.to_string(),
            target: target.to_string(),
            text: text.to_string(),
            depth,
            from_user,
        },
    )
    .await?
    {
        Reply::Sent { detail } => Ok(detail),
        Reply::Error { message } => bail!(message),
        _ => bail!("Unexpected session response"),
    }
}

/// Sends one local message, retrying once against a freshly discovered server when the daemon
/// retired between the scan and the write. A wakeup must never be lost to a hub restart.
async fn send_local(
    home: &Path,
    local: &Local,
    from: &str,
    target: &str,
    text: &str,
    depth: Option<u8>,
    from_user: bool,
) -> Result<String> {
    match send_local_once(local, from, target, text, depth, from_user).await {
        Err(error) if is_stale_socket_err(&error) => {
            let fresh = discover_local_servers(home).await?;
            send_local_once(&fresh, from, target, text, depth, from_user).await
        }
        result => result,
    }
}

/// Kept out of `main`'s frame: a daemon never runs a `sessions` subcommand.
#[inline(never)]
pub(crate) fn cli(args: &[String]) -> Result<()> {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "multibotd sessions list [--local] [--json]\n\
             multibotd sessions send <target-name-or-id> <message> [--from <sender>]\n\
             multibotd sessions restart [<target-name-or-id>] [--handover <file>]\n\n\
             A target may name the host it lives on: sessions send \"VPS Hetzner:<id>\" \"<message>\"\n\
             `sessions list` prints peer chats with that host-qualified id, ready to paste back.\n\
             --local skips peer hosts. restart defaults to the current MULTIBOT_SESSION_ID or self."
        );
        return Ok(());
    }
    let home = dirs::home_dir().context("No home directory")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            match args[0].as_str() {
                "list" => list(&home, args).await,
                "send" => send(&home, args).await,
                "restart" => restart(&home, args).await,
                // Serves one request from a peer daemon; it never reaches another host.
                "peer-rpc" => {
                    ensure!(args.len() == 1, "Usage: sessions peer-rpc");
                    peer_rpc(&home).await
                }
                _ => bail!("Unknown sessions command; use --help"),
            }
        })
}

const MAX_HANDOVER_NOTE_BYTES: usize = 6 * 1024;

fn parse_restart_args(args: &[String]) -> Result<(Option<String>, Option<PathBuf>)> {
    let mut target = None;
    let mut handover = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--handover" => {
                let file = iter.next().context("--handover requires a file path")?;
                handover = Some(PathBuf::from(file));
            }
            other if other.starts_with("--handover=") => {
                let file = other.trim_start_matches("--handover=");
                ensure!(!file.is_empty(), "--handover requires a file path");
                handover = Some(PathBuf::from(file));
            }
            other if other.starts_with("--") => {
                bail!("Unknown sessions restart option {other}; use --help");
            }
            other => {
                ensure!(
                    target.is_none(),
                    "Usage: sessions restart [<target-name-or-id>] [--handover <file>]"
                );
                target = Some(other.to_string());
            }
        }
    }
    Ok((target, handover))
}

fn read_handover_file(path: &Path) -> Result<String> {
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("Handover file not found: {}", path.display()))?;
    ensure!(metadata.is_file(), "Handover path is not a file: {}", path.display());
    ensure!(
        metadata.len() as usize <= MAX_HANDOVER_NOTE_BYTES,
        "Handover file is larger than 6 KiB: {}",
        path.display()
    );
    let bytes = std::fs::read(path)
        .with_context(|| format!("Could not read handover file: {}", path.display()))?;
    let text = String::from_utf8(bytes)
        .with_context(|| format!("Handover file is not valid UTF-8: {}", path.display()))?;
    Ok(text)
}

async fn restart(home: &Path, args: &[String]) -> Result<()> {
    let (target, handover_file) = parse_restart_args(&args[1..])?;
    let target = match target.as_deref() {
        None | Some("self") => std::env::var("MULTIBOT_SESSION_ID")
            .ok()
            .filter(|id| !id.trim().is_empty())
            .context("No target session: pass a name/id or run inside a Multibot chat")?,
        Some(target) => target.to_string(),
    };
    let handover_note = match handover_file {
        Some(path) => Some(read_handover_file(&path)?),
        None => None,
    };
    let local = discover_local_servers(home).await?;
    let metadata = providers::MetadataStore::load(home);
    let resolved = resolve(&local.sessions, &target, &metadata)?;
    let session_id = resolved.id.clone();
    let server = local
        .server_for(&session_id, &session_id)
        .context("No running multibotd session socket; connect Multibot first")?
        .clone();
    match rpc(
        &server,
        &Request::Restart {
            target: session_id,
            handover_note,
        },
    )
    .await?
    {
        Reply::Restarted {
            session_id: _,
            agent: _,
            detail,
        } => {
            println!("{detail}");
            Ok(())
        }
        Reply::Error { message } => bail!(message),
        _ => bail!("Unexpected session response"),
    }
}

async fn list(home: &Path, args: &[String]) -> Result<()> {
    let (mut json, mut local_only) = (false, false);
    for arg in &args[1..] {
        match arg.as_str() {
            "--json" => json = true,
            "--local" => local_only = true,
            other => bail!("Unknown sessions list option {other}; use --help"),
        }
    }
    let local = discover_local_servers(home).await?;
    let mut sessions = local.sessions.clone();
    if !local_only {
        sessions.extend(peer_sessions(home).await);
    }
    ensure!(
        !local.servers.is_empty() || !sessions.is_empty(),
        "No running multibotd session socket; connect Multibot first"
    );
    sessions.sort_by(|a, b| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if json {
        serde_json::to_writer(&mut out, &sessions)?;
        writeln!(out)?;
    } else {
        for session in sessions {
            writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}",
                session.title,
                session.id,
                session.agent.label(),
                session.cwd.as_deref().unwrap_or(""),
                if session.working { "working" } else { "idle" }
            )?;
        }
    }
    Ok(())
}

/// Sessions every peer reports, each id prefixed with its host so the printed value can be pasted
/// straight back into `sessions send`. An offline or unreachable peer is skipped: one dead VPS
/// must never break a local listing.
async fn peer_sessions(home: &Path) -> Vec<SessionSummary> {
    let mut tasks = tokio::task::JoinSet::new();
    for peer in PeerRegistry::load(home).peers {
        tasks.spawn(async move {
            let reply = call_peer(&peer, &PeerRpcRequest::ListLocal, PEER_LIST_TIMEOUT).await;
            (peer, reply)
        });
    }
    let mut sessions = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let Ok((peer, Ok(PeerRpcReply::List { sessions: remote }))) = joined else {
            continue;
        };
        sessions.extend(remote.into_iter().map(|session| SessionSummary {
            id: format!("{}:{}", peer.name, session.id),
            ..session
        }));
    }
    sessions
}

async fn send(home: &Path, args: &[String]) -> Result<()> {
    ensure!(
        args.len() == 3 || (args.len() == 5 && args[3] == "--from"),
        "Usage: sessions send <target> <message> [--from <sender>]"
    );
    let local = discover_local_servers(home).await?;
    let metadata = providers::MetadataStore::load(home);
    let from = if args.len() == 5 {
        args[4].clone()
    } else {
        std::env::var("MULTIBOT_SESSION_ID").unwrap_or_else(|_| "CLI".into())
    };
    // A local sender resolves to its canonical id, so the receiving daemon can name the chat and
    // inherit its depth chain.
    let from = if local.sessions.iter().any(|s| {
        s.id == from
            || s.title.eq_ignore_ascii_case(&from)
            || metadata
                .get(&s.id)
                .and_then(|m| m.native_session_id.as_deref())
                == Some(from.as_str())
    }) {
        resolve(&local.sessions, &from, &metadata)?.id.clone()
    } else {
        from
    };
    let registry = PeerRegistry::load(home);
    let text = args[2].clone();
    match registry.split_target(&args[1]) {
        TargetScope::Local(target) => {
            let target = resolve(&local.sessions, target, &metadata)?.id.clone();
            deliver_local(home, &local, from, target, text).await
        }
        TargetScope::Peer { peer, target } => {
            let depth = local.next_depth(home, &from).await?;
            let remote_from = registry.format_remote_from(&from);
            send_to_peer(&peer, &remote_from, target, &text, depth).await
        }
        TargetScope::SearchAll(raw) => match resolve(&local.sessions, raw, &metadata) {
            // A local session costs no SSH round trip at all.
            Ok(target) => {
                let target = target.id.clone();
                deliver_local(home, &local, from, target, text).await
            }
            // A local clash is the user's to settle, and with no peers there is nowhere else to
            // look.
            Err(error) if is_ambiguous(&error) || registry.peers.is_empty() => Err(error),
            Err(_) => {
                let found = find_peer_session(home, raw).await;
                match found.as_slice() {
                    [] => bail!("No local or peer session matching '{raw}'"),
                    [(peer, session)] => {
                        let depth = local.next_depth(home, &from).await?;
                        let remote_from = registry.format_remote_from(&from);
                        send_to_peer(peer, &remote_from, &session.id, &text, depth).await
                    }
                    many => {
                        let options: Vec<String> = many
                            .iter()
                            .map(|(peer, session)| format!("{}:{}", peer.name, session.id))
                            .collect();
                        bail!(
                            "Ambiguous target '{raw}' across hosts: {}",
                            options.join(", ")
                        )
                    }
                }
            }
        },
    }
}

/// The resolver carries no typed error kind, so this is the one place that reads its message.
fn is_ambiguous(error: &anyhow::Error) -> bool {
    error.to_string().starts_with("Ambiguous")
}

/// Every peer's copy of a bare-name target. Exact ids win over titles, so a full UUID never loses
/// to a chat that merely shares its text.
async fn find_peer_session(home: &Path, raw: &str) -> Vec<(PeerHost, SessionSummary)> {
    let mut tasks = tokio::task::JoinSet::new();
    for peer in PeerRegistry::load(home).peers {
        let raw = raw.to_string();
        tasks.spawn(async move {
            let reply = call_peer(&peer, &PeerRpcRequest::ListLocal, PEER_LIST_TIMEOUT).await;
            (peer, raw, reply)
        });
    }
    let (mut by_id, mut by_title) = (Vec::new(), Vec::new());
    while let Some(joined) = tasks.join_next().await {
        let Ok((peer, raw, Ok(PeerRpcReply::List { sessions }))) = joined else {
            continue;
        };
        for session in sessions {
            if session.id == raw {
                by_id.push((peer.clone(), session));
            } else if session.title.eq_ignore_ascii_case(&raw) {
                by_title.push((peer.clone(), session));
            }
        }
    }
    if by_id.is_empty() { by_title } else { by_id }
}

async fn deliver_local(
    home: &Path,
    local: &Local,
    from: String,
    target: String,
    text: String,
) -> Result<()> {
    println!(
        "{}",
        send_local(home, local, &from, &target, &text, None, false).await?
    );
    Ok(())
}

async fn send_to_peer(
    peer: &PeerHost,
    from: &str,
    target: &str,
    text: &str,
    depth: u8,
) -> Result<()> {
    let request = PeerRpcRequest::SendLocal {
        from: from.to_string(),
        target: target.to_string(),
        text: text.to_string(),
        depth: Some(depth),
        from_user: false,
    };
    match call_peer(peer, &request, PEER_SEND_TIMEOUT).await? {
        PeerRpcReply::Sent { detail } => {
            println!("{detail}");
            Ok(())
        }
        PeerRpcReply::Error { message } => bail!(message),
        PeerRpcReply::List { .. } => bail!("Unexpected session response"),
    }
}

/// Serves one peer request read from stdin. It reaches local sockets only, so a peer can never
/// bounce a message on to a third host. A business error still prints a JSON reply, so the caller
/// shows the real message instead of a generic SSH failure.
async fn peer_rpc(home: &Path) -> Result<()> {
    let mut line = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_REQUEST_BYTES + 1)
        .read_until(b'\n', &mut line)?;
    ensure!(line.len() as u64 <= MAX_REQUEST_BYTES, "Request too large");
    let reply = match serde_json::from_slice::<PeerRpcRequest>(&line) {
        Ok(request) => peer_rpc_reply(home, request)
            .await
            .unwrap_or_else(|error| PeerRpcReply::Error {
                message: error.to_string(),
            }),
        Err(error) => PeerRpcReply::Error {
            message: format!("Invalid peer request: {error}"),
        },
    };
    println!("{}", serde_json::to_string(&reply)?);
    Ok(())
}

async fn peer_rpc_reply(home: &Path, request: PeerRpcRequest) -> Result<PeerRpcReply> {
    match request {
        PeerRpcRequest::ListLocal => Ok(PeerRpcReply::List {
            sessions: discover_local_servers(home).await?.sessions,
        }),
        PeerRpcRequest::SendLocal {
            from,
            target,
            text,
            depth,
            from_user,
        } => {
            let local = discover_local_servers(home).await?;
            let metadata = providers::MetadataStore::load(home);
            let target = resolve(&local.sessions, &target, &metadata)?.id.clone();
            let detail = send_local(home, &local, &from, &target, &text, depth, from_user).await?;
            Ok(PeerRpcReply::Sent { detail })
        }
        PeerRpcRequest::RoomTurn {
            turn,
            target_session_id,
            prompt,
            cwd,
        } => {
            // A sleeping hub behind this host is woken here, exactly as a `sessions` call does.
            let local = discover_local_servers(home).await?;
            let server = local
                .server_for(&target_session_id, &target_session_id)
                .context("No running multibotd session socket; connect Multibot first")?
                .clone();
            let request = Request::RoomTurn {
                turn,
                target_session_id,
                prompt,
                cwd,
            };
            match rpc(&server, &request).await? {
                Reply::Sent { detail } => Ok(PeerRpcReply::Sent { detail }),
                Reply::Error { message } => bail!(message),
                _ => bail!("Unexpected session response"),
            }
        }
        PeerRpcRequest::RoomReply { turn, text } => {
            let local = discover_local_servers(home).await?;
            let server = local
                .any_server()
                .context("No running multibotd session socket; connect Multibot first")?
                .clone();
            match rpc(&server, &Request::RoomReply { turn, text }).await? {
                Reply::Sent { detail } => Ok(PeerRpcReply::Sent { detail }),
                Reply::Error { message } => bail!(message),
                _ => bail!("Unexpected session response"),
            }
        }
    }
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

    fn room_turn() -> crate::rooms::RoomTurn {
        crate::rooms::RoomTurn {
            room_id: "r-1".into(),
            parent_id: "m-1".into(),
            member: multibot_proto::RoomMember {
                session_id: "VPS Hetzner:abc".into(),
                alias: "endless".into(),
                display_name: "Endless".into(),
                agent: AgentKind::Codex,
            },
            reply_to_peer: Some("VPS Contabo".into()),
        }
    }

    #[test]
    fn room_turns_and_replies_round_trip_on_the_wire() {
        let request = PeerRpcRequest::RoomTurn {
            turn: room_turn(),
            target_session_id: "abc".into(),
            prompt: "hi".into(),
            cwd: None,
        };
        let wire = serde_json::to_string(&request).unwrap();
        assert!(wire.contains(r#""op":"room_turn""#), "{wire}");
        match serde_json::from_str::<PeerRpcRequest>(&wire).unwrap() {
            PeerRpcRequest::RoomTurn {
                turn,
                target_session_id,
                prompt,
                cwd,
            } => {
                assert_eq!(target_session_id, "abc");
                assert_eq!(prompt, "hi");
                assert_eq!(cwd, None);
                assert_eq!(turn.member.session_id, "VPS Hetzner:abc");
                assert_eq!(turn.reply_to_peer.as_deref(), Some("VPS Contabo"));
            }
            _ => panic!("expected a room turn, got {wire}"),
        }

        let reply = PeerRpcRequest::RoomReply {
            turn: room_turn(),
            text: "done".into(),
        };
        let wire = serde_json::to_string(&reply).unwrap();
        assert!(wire.contains(r#""op":"room_reply""#), "{wire}");
        assert!(matches!(
            serde_json::from_str::<PeerRpcRequest>(&wire).unwrap(),
            PeerRpcRequest::RoomReply { text, .. } if text == "done"
        ));

        let request = Request::RoomTurn {
            turn: room_turn(),
            target_session_id: "abc".into(),
            prompt: "hi".into(),
            cwd: Some("/srv/app".into()),
        };
        let wire = serde_json::to_string(&request).unwrap();
        assert!(wire.contains(r#""op":"room_turn""#), "{wire}");
        match serde_json::from_str::<Request>(&wire).unwrap() {
            Request::RoomTurn {
                target_session_id,
                prompt,
                cwd,
                ..
            } => {
                assert_eq!(target_session_id, "abc");
                assert_eq!(prompt, "hi");
                assert_eq!(cwd.as_deref(), Some("/srv/app"));
            }
            _ => panic!("expected a room turn request, got {wire}"),
        }
        let request = Request::RoomReply {
            turn: room_turn(),
            text: "done".into(),
        };
        let wire = serde_json::to_string(&request).unwrap();
        assert!(wire.contains(r#""op":"room_reply""#), "{wire}");
        assert!(matches!(
            serde_json::from_str::<Request>(&wire).unwrap(),
            Request::RoomReply { text, .. } if text == "done"
        ));
        // A turn the owning host queued itself carries no reply address at all.
        let mut local = room_turn();
        local.reply_to_peer = None;
        let wire = serde_json::to_string(&Request::RoomReply {
            turn: local,
            text: "done".into(),
        })
        .unwrap();
        assert!(!wire.contains("reply_to_peer"), "{wire}");
    }

    #[test]
    fn depth_and_peer_messages_round_trip_on_the_wire() {
        let request = Request::NextDepth { from: "hub".into() };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"op":"next_depth","from":"hub"}"#
        );
        assert!(matches!(
            serde_json::from_str::<Reply>(r#"{"result":"depth","depth":3}"#).unwrap(),
            Reply::Depth { depth: 3 }
        ));
        let request = PeerRpcRequest::SendLocal {
            from: "VPS Contabo:hub".into(),
            target: "abc-123".into(),
            text: "ping".into(),
            depth: Some(2),
            from_user: false,
        };
        let wire = serde_json::to_string(&request).unwrap();
        assert!(wire.contains(r#""op":"send_local""#), "{wire}");
        assert!(matches!(
            serde_json::from_str::<PeerRpcRequest>(&wire).unwrap(),
            PeerRpcRequest::SendLocal {
                depth: Some(2),
                from_user: false,
                ..
            }
        ));
        // A sender that predates the depth field still decodes.
        assert!(matches!(
            serde_json::from_str::<PeerRpcRequest>(
                r#"{"op":"send_local","from":"a","target":"b","text":"c"}"#
            )
            .unwrap(),
            PeerRpcRequest::SendLocal {
                depth: None,
                from_user: false,
                ..
            }
        ));
        assert!(matches!(
            serde_json::from_str::<PeerRpcRequest>(r#"{"op":"list_local"}"#).unwrap(),
            PeerRpcRequest::ListLocal
        ));
        let reply = PeerRpcReply::List {
            sessions: Vec::new(),
        };
        let wire = serde_json::to_string(&reply).unwrap();
        assert_eq!(wire, r#"{"result":"list","sessions":[]}"#);
        assert!(matches!(
            serde_json::from_str::<PeerRpcReply>(&wire).unwrap(),
            PeerRpcReply::List { sessions } if sessions.is_empty()
        ));
        assert!(matches!(
            serde_json::from_str::<PeerRpcReply>(r#"{"result":"error","message":"nope"}"#).unwrap(),
            PeerRpcReply::Error { message } if message == "nope"
        ));
    }

    #[tokio::test]
    async fn depth_reply_tracks_the_chain_and_refuses_the_fifth_hop() {
        let home = std::env::temp_dir().join(format!(
            "multibot-socket-depth-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(home.join(".multibot/queues")).unwrap();
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, _) = std::sync::mpsc::channel();
        let router = Sessions::new(home.clone(), ProcessManager::new(home.clone(), out), disk);
        let guard = router.listen().await.unwrap();
        // `hub` last received a depth-2 message, so its next send inherits hop 3.
        router.admit("other", "hub", 2, true, false).unwrap();
        let reply = rpc(
            &guard.0,
            &Request::NextDepth {
                from: "hub".into(),
            },
        )
        .await
        .unwrap();
        assert!(matches!(reply, Reply::Depth { depth: 3 }));
        router.admit("other", "hub", 4, true, false).unwrap();
        let reply = rpc(
            &guard.0,
            &Request::NextDepth {
                from: "hub".into(),
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            reply,
            Reply::Error { message } if message.contains("depth limit")
        ));
        drop(guard);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn discovery_clients_outwait_the_server_handler_that_serves_them() {
        for request in [
            send_request(),
            Request::List,
            Request::RoomTurn {
                turn: room_turn(),
                target_session_id: "abc".into(),
                prompt: "hi".into(),
                cwd: None,
            },
            Request::RoomReply {
                turn: room_turn(),
                text: "done".into(),
            },
        ] {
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
        let mut waiting = std::pin::pin!(reserve_slot(&slots, &queued));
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
    #[test]
    fn restart_request_round_trips_and_parses_cli_args() {
        let request = Request::Restart {
            target: "self".into(),
            handover_note: Some("/compact".into()),
        };
        let wire = serde_json::to_string(&request).unwrap();
        assert!(wire.contains("\"op\":\"restart\""), "{wire}");
        let decoded: Request = serde_json::from_str(&wire).unwrap();
        assert!(matches!(
            decoded,
            Request::Restart { target, handover_note }
                if target == "self" && handover_note.as_deref() == Some("/compact")
        ));
        assert_eq!(
            rpc_timeout(&Request::Restart {
                target: "self".into(),
                handover_note: None,
            }),
            Duration::from_secs(50)
        );
        let reply = Reply::Restarted {
            session_id: "abc".into(),
            agent: AgentKind::Claude,
            detail: "ok".into(),
        };
        let wire = serde_json::to_string(&reply).unwrap();
        assert!(wire.contains("\"result\":\"restarted\""), "{wire}");
        let args = vec![
            "chat-1".to_string(),
            "--handover".to_string(),
            "/tmp/notes.md".to_string(),
        ];
        let (target, handover) = parse_restart_args(&args).unwrap();
        assert_eq!(target.as_deref(), Some("chat-1"));
        assert_eq!(handover, Some(PathBuf::from("/tmp/notes.md")));
        let (target, handover) = parse_restart_args(&[]).unwrap();
        assert_eq!(target, None);
        assert_eq!(handover, None);
        let err =
            parse_restart_args(&["/tmp/notes.md".to_string(), "--handover".to_string()])
                .unwrap_err();
        assert!(
            err.to_string().contains("--handover requires a file path"),
            "{err}"
        );
        assert!(parse_restart_args(&["a".into(), "b".into()]).is_err());
        assert!(parse_restart_args(&["--bogus".into()]).is_err());
    }

}
