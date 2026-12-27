use crate::{
    Daemon, compute_binary_hash,
    host_bridge::{self, HostBridge},
    watcher::{DiskJob, spawn_disk_lane},
};
use anyhow::{Context, Result, bail, ensure};
use multibot_proto::{ClientRequest, ServerEvent};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt},
    net::UnixListener,
    sync::mpsc,
};

const START_TIMEOUT: Duration = Duration::from_secs(8);
/// How often a retiring hub checks whether its last turn ended.
const RETIRE_POLL: Duration = Duration::from_millis(250);
/// Starts the shared hub if this host runs none, then exits.
pub(crate) const ENSURE_FLAG: &str = "--ensure-hub";
type ClientId = u64;
type Clients = Arc<Mutex<HashMap<ClientId, ClientConn>>>;

struct ClientConn {
    tx: mpsc::Sender<String>,
    disconnect: mpsc::UnboundedSender<()>,
    watching_directory: bool,
    watched_sessions: HashSet<String>,
    browser_bindings: HashSet<(String, String)>,
    /// Said in its `Hello` that it decodes `PromptQueueSnapshot`; older desktops would not.
    queue_snapshots: bool,
    /// Asked in its `Hello` for `BridgeMachines`, and already got the first list.
    bridge_machines: bool,
}

enum Input {
    Connected(ClientId, ClientConn),
    Line(ClientId, String),
    Disconnected(ClientId),
}

struct SocketGuard(PathBuf);
impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn root() -> Result<PathBuf> {
    let root = dirs::home_dir()
        .context("HOME is unavailable")?
        .join(".multibot");
    match std::fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                std::fs::symlink_metadata(&root)?.is_dir(),
                "Hub directory is redirected"
            );
        }
        Err(e) => return Err(e.into()),
    }
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    Ok(root)
}

fn lock_file(root: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("hub.lock"))?)
}

fn try_lock(file: &File) -> bool {
    // flock follows the open file description, so the child can inherit this exact lock.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

fn spawn(root: &Path, lock: File) -> Result<()> {
    let fd = lock.as_raw_fd();
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--hub")
        .arg("--hub-lock-fd")
        .arg(fd.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if crate::host_helper::is_enabled() {
        command.arg(crate::host_helper::ENABLE_FLAG);
    }
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Only the lock holder may remove an abandoned socket.
    match std::fs::remove_file(root.join("hub.sock")) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut child = command.spawn()?;
    // Reap an early failure without tying the hub lifetime to this SSH bridge.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub(crate) fn connect() -> Result<UnixStream> {
    let root = root()?;
    let path = root.join("hub.sock");
    ensure!(path.as_os_str().len() < 104, "Hub socket path is too long");
    let hash = compute_binary_hash();
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        // A retiring hub can close between connect and handshake. Retry that race
        // under the same deadline instead of silently creating a direct daemon.
        let attempt = (|| -> Result<Option<UnixStream>> {
            let mut stream = UnixStream::connect(&path)?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "Hub startup deadline elapsed");
            stream.set_read_timeout(Some(remaining))?;
            stream.set_write_timeout(Some(remaining))?;
            writeln!(
                stream,
                "{}",
                json!({"__hub_op":"handshake","binary_hash":hash})
            )?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let reply: serde_json::Value = serde_json::from_str(&line)?;
            if reply["binary_hash"] != hash && reply["busy"] != true {
                writeln!(stream, "{}", json!({"__hub_op":"replace"}))?;
                line.clear();
                reader.read_line(&mut line)?;
                let reply: serde_json::Value = serde_json::from_str(&line)?;
                if reply["replacing"] == true {
                    return Ok(None);
                }
            }
            stream.set_read_timeout(None)?;
            stream.set_write_timeout(None)?;
            Ok(Some(stream))
        })();
        if let Ok(Some(stream)) = attempt {
            return Ok(stream);
        }
        let lock = lock_file(&root)?;
        if try_lock(&lock) {
            spawn(&root, lock)?;
        }
        if Instant::now() >= deadline {
            bail!("Timed out starting shared hub");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Starts the shared hub when this host has none, so a wakeup from an agent, a timer or a peer
/// VPS still lands while every laptop and phone is off.
///
/// `connect` already spawns a detached hub under the lock and waits for its handshake, and that
/// handshake only answers after `Daemon::new` bound the daemon's session socket. Dropping the
/// probe stream then leaves the hub with a fresh idle grace window, long enough for the caller to
/// deliver the wakeup and for the woken session to start work.
pub(crate) fn ensure_running() -> Result<()> {
    // Dropping the probe closes the connection, so the hub falls back to its idle grace window
    // instead of staying pinned by a client that already left.
    let _probe = connect()?;
    Ok(())
}

pub(crate) fn bridge(mut stream: UnixStream) -> Result<()> {
    let mut input = stream.try_clone()?;
    let stdin = std::thread::Builder::new().name("hub-stdin".into()).spawn(
        move || -> std::io::Result<()> {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                writeln!(input, "{}", line?)?;
            }
            writeln!(input, "{}", json!({"__hub_op":"drain"}))?;
            Ok(())
        },
    )?;
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if line.starts_with("{\"__hub_op\":\"drained\"") {
            let _ = stdin.join();
            break;
        }
        output.write_all(line.as_bytes())?;
        output.flush()?;
    }
    Ok(())
}

pub(crate) fn run() -> Result<()> {
    let root = root()?;
    let args: Vec<_> = std::env::args().collect();
    let lock = if let Some(index) = args.iter().position(|a| a == "--hub-lock-fd") {
        let fd: i32 = args
            .get(index + 1)
            .context("Missing hub lock fd")?
            .parse()?;
        ensure!(fd > 2, "Invalid hub lock fd");
        let file = unsafe { File::from_raw_fd(fd) };
        // Agent children must never inherit the hub's lifetime lock.
        ensure!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
            "Cannot protect hub lock"
        );
        file
    } else {
        lock_file(&root)?
    };
    if !try_lock(&lock) {
        return Ok(());
    }
    let (disk_tx, disk) = spawn_disk_lane(std::thread::Builder::new().name("hub-disk".into()))?;
    let (interactive_tx, interactive) = spawn_disk_lane(
        std::thread::Builder::new()
            .name("hub-interactive".into())
            .stack_size(512 * 1024),
    )?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(serve(root.clone(), disk_tx, interactive_tx));
    drop(rt);
    let _ = disk.join();
    let _ = interactive.join();
    drop(lock);
    if result? {
        start_successor(&root);
    }
    Ok(())
}

/// The installed binary, unless it is the one already running. Relaunching that one could loop,
/// because a client with a third binary would retire it again.
#[cold]
#[inline(never)]
fn successor_binary(root: &Path) -> Option<PathBuf> {
    let installed = std::fs::canonicalize(root.join("multibotd")).ok()?;
    // A binary deleted by the upgrade no longer resolves, which also means it was replaced.
    let running = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    (running.as_ref() != Some(&installed)).then_some(installed)
}

/// Starts the upgraded hub, so prompts waiting on disk go out even while every client is off.
/// The caller must have released `hub.lock`.
#[cold]
#[inline(never)]
fn start_successor(root: &Path) {
    let Some(binary) = successor_binary(root) else {
        return;
    };
    let mut command = Command::new(&binary);
    command
        .arg(ENSURE_FLAG)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if crate::host_helper::is_enabled() {
        command.arg(crate::host_helper::ENABLE_FLAG);
    }
    if let Err(error) = command.spawn() {
        eprintln!("Cannot start {}: {error}", binary.display());
    }
}

fn session_ids(event: &ServerEvent) -> Option<Vec<&str>> {
    match event {
        ServerEvent::HistoryAppend { session_id, .. }
        | ServerEvent::PromptStatus { session_id, .. }
        | ServerEvent::PromptQueueSnapshot { session_id, .. }
        | ServerEvent::SessionInterrupted { session_id, .. }
        | ServerEvent::SessionArchived { session_id, .. }
        | ServerEvent::PermissionResolved { session_id, .. } => Some(vec![session_id]),
        ServerEvent::PermissionRequest { prompt } => Some(vec![&prompt.session_id]),
        ServerEvent::SessionUpdated { session } | ServerEvent::SessionSpawned { session } => {
            Some(vec![&session.id])
        }
        ServerEvent::HarnessSwitched { previous, session } => Some(vec![&previous.id, &session.id]),
        _ => None,
    }
}

fn deliver(clients: &Clients, origin: Option<ClientId>, event: ServerEvent) {
    let line = match multibot_proto::encode_line(&event) {
        Ok(line) => line,
        Err(_) => return,
    };
    let ids = session_ids(&event);
    for (id, client) in clients.lock().unwrap().iter() {
        if matches!(event, ServerEvent::PromptQueueSnapshot { .. }) && !client.queue_snapshots {
            continue;
        }
        let subscribed = match &event {
            ServerEvent::RoomCreated { .. }
            | ServerEvent::RoomUpdated { .. }
            | ServerEvent::RoomDeleted { .. }
            | ServerEvent::RoomMessageAppend { .. } => true,
            ServerEvent::BridgeMachines { .. } => client.bridge_machines,
            ServerEvent::Sessions { .. } if origin.is_none() => client.watching_directory,
            ServerEvent::History { session_id, .. } if origin.is_none() => {
                client.watched_sessions.contains(session_id)
            }
            ServerEvent::BrowserCommand {
                session_id,
                binding_id,
                ..
            } => client
                .browser_bindings
                .contains(&(session_id.clone(), binding_id.clone())),
            _ => ids.as_ref().is_some_and(|ids| {
                client.watching_directory
                    || ids.iter().any(|id| client.watched_sessions.contains(*id))
            }),
        };
        if origin == Some(*id) || subscribed {
            // A stalled SSH reader must not grow the shared hub without bound.
            if client.tx.try_send(line.clone()).is_err() {
                let _ = client.disconnect.send(());
            }
        }
    }
}

/// Sends one client the current laptops, and from then on every change. Both happen in one step, so
/// the client cannot miss a change or end up with an older list.
#[cold]
#[inline(never)]
fn announce_machines(clients: &Clients, id: ClientId, host_bridge: &HostBridge) {
    let machines = host_bridge.machine_infos();
    let Ok(line) = multibot_proto::encode_line(&ServerEvent::BridgeMachines { machines }) else {
        return;
    };
    if let Some(client) = clients.lock().unwrap().get_mut(&id) {
        client.bridge_machines = true;
        if client.tx.try_send(line).is_err() {
            let _ = client.disconnect.send(());
        }
    }
}

async fn connection(
    stream: tokio::net::UnixStream,
    id: ClientId,
    input: mpsc::UnboundedSender<Input>,
) {
    let (read, mut write) = stream.into_split();
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let (disconnect, mut disconnected) = mpsc::unbounded_channel();
    let client = ClientConn {
        tx,
        disconnect,
        watching_directory: false,
        watched_sessions: HashSet::new(),
        browser_bindings: HashSet::new(),
        queue_snapshots: false,
        bridge_machines: false,
    };
    if input.send(Input::Connected(id, client)).is_err() {
        return;
    }
    let reader = async {
        let mut lines = tokio::io::BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if input.send(Input::Line(id, line)).is_err() {
                break;
            }
        }
        let _ = input.send(Input::Disconnected(id));
    };
    let writer = async {
        while let Some(line) = rx.recv().await {
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    };
    tokio::pin!(reader, writer);
    tokio::select! {
        _ = &mut reader => { writer.await; }
        _ = &mut writer => { let _ = input.send(Input::Disconnected(id)); }
        _ = disconnected.recv() => { let _ = input.send(Input::Disconnected(id)); }
    }
}

/// Finishes one client's replies after its stdin closed, without holding up the other clients.
///
/// Each reply relay outlives its disk jobs, so joining the relays drains every response before the
/// bridge is told. The hub loop then releases the client through the normal disconnect path.
#[cold]
#[inline(never)]
fn spawn_drain(
    id: ClientId,
    relays: Vec<tokio::task::JoinHandle<()>>,
    wire: mpsc::Sender<String>,
    input: mpsc::UnboundedSender<Input>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        for relay in relays {
            let _ = relay.await;
        }
        let _ = wire.try_send("{\"__hub_op\":\"drained\"}\n".into());
        let _ = input.send(Input::Disconnected(id));
    })
}

/// Binds an owner-only socket at `path`, replacing one a crashed hub left behind.
fn bind_socket(path: PathBuf) -> Result<(UnixListener, SocketGuard)> {
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(&path)?;
    let socket = SocketGuard(path);
    std::fs::set_permissions(&socket.0, std::fs::Permissions::from_mode(0o600))?;
    Ok((listener, socket))
}

/// Runs the hub until it is idle or replaced. Returns whether a newer binary is taking over.
async fn serve(
    root: PathBuf,
    disk_tx: std::sync::mpsc::Sender<DiskJob>,
    interactive_tx: std::sync::mpsc::Sender<DiskJob>,
) -> Result<bool> {
    let (listener, _socket) = bind_socket(root.join("hub.sock"))?;
    // Only the hub holds this socket. Its lock makes it the one daemon laptops register with.
    let host_bridge = HostBridge::default();
    let _host_socket = match bind_socket(root.join(host_bridge::SOCKET_NAME)) {
        Ok((listener, guard)) => {
            host_bridge.serve(listener);
            Some(guard)
        }
        Err(error) => {
            eprintln!("Host helper socket unavailable: {error:#}");
            None
        }
    };
    let (events, mut event_rx) = mpsc::unbounded_channel();
    let mut daemon = Daemon::new(events.clone(), disk_tx, interactive_tx).await?;
    let clients: Clients = Arc::new(Mutex::new(HashMap::new()));
    let (input, mut inputs) = mpsc::unbounded_channel();
    let mut connections = Vec::new();
    let mut next_id = 0;
    let mut pending: HashMap<ClientId, Vec<tokio::task::JoinHandle<()>>> = HashMap::new();
    let grace = Duration::from_millis(
        std::env::var("MULTIBOT_HUB_IDLE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300_000),
    );
    let idle = tokio::time::sleep(grace);
    tokio::pin!(idle);
    let mut pending_replace = false;
    let replacement_check = tokio::time::sleep(RETIRE_POLL);
    tokio::pin!(replacement_check);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                next_id += 1;
                connections.retain(|task: &tokio::task::JoinHandle<()>| !task.is_finished());
                connections.push(tokio::spawn(connection(stream, next_id, input.clone())));
            }
            Some(event) = event_rx.recv() => {
                deliver(&clients, None, event);
                if clients.lock().unwrap().is_empty() { idle.as_mut().reset(tokio::time::Instant::now() + grace); }
            }
            _ = &mut idle => {
                if clients.lock().unwrap().is_empty()
                    && !daemon.process_mgr.has_live_work()
                    && !daemon.proactive_mgr.has_enabled_sessions()
                {
                    break;
                }
                idle.as_mut().reset(tokio::time::Instant::now() + grace);
            }
            _ = &mut replacement_check, if pending_replace => {
                if !daemon.process_mgr.has_active_turns() { break; }
                replacement_check.as_mut().reset(tokio::time::Instant::now() + RETIRE_POLL);
            }
            Some(message) = inputs.recv() => {
                match message {
                    Input::Connected(id, client) => {
                        clients.lock().unwrap().insert(id, client);
                    }
                    Input::Disconnected(id) => {
                        disconnect(&clients, id, &mut daemon);
                        if let Some(machines) = host_bridge.disconnect(id) { deliver(&clients, None, ServerEvent::BridgeMachines { machines }); }
                        if let Some(tasks) = pending.remove(&id) { for task in tasks { task.abort(); } }
                    }
                    Input::Line(id, line) => {
                        let Some(wire) = clients.lock().unwrap().get(&id).map(|c| c.tx.clone()) else { continue; };
                        if line.trim().is_empty() { continue; }
                        let Some(line) = host_bridge.take_reply(id, line) else { continue; };
                        if let Ok(control) = serde_json::from_str::<serde_json::Value>(&line)
                            && let Some(op) = control["__hub_op"].as_str()
                        {
                            let retire = match op {
                                "handshake" => control["binary_hash"].as_str().is_some_and(|hash| hash != daemon.binary_hash),
                                "replace" => true,
                                _ => false,
                            };
                            if retire && !pending_replace {
                                pending_replace = true;
                                daemon.process_mgr.begin_retiring();
                                // Leaves the new client time to ask for the replacement itself.
                                replacement_check.as_mut().reset(tokio::time::Instant::now() + RETIRE_POLL);
                            }
                            match op {
                                "handshake" => {
                                    let _ = wire.try_send(format!("{}\n", json!({"binary_hash":daemon.binary_hash,"busy":daemon.process_mgr.has_active_turns()})));
                                }
                                "replace" => {
                                    let replacing = !daemon.process_mgr.has_active_turns();
                                    let _ = wire.try_send(format!("{}\n", json!({"replacing":replacing})));
                                    if replacing { break; }
                                }
                                "drain" => {
                                    // Kept in `pending`, so shutdown waits for it and a lost client aborts it.
                                    let relays = pending.remove(&id).unwrap_or_default();
                                    pending.insert(id, vec![spawn_drain(id, relays, wire, input.clone())]);
                                }
                                _ => {}
                            }
                            continue;
                        }
                        let mut request = match multibot_proto::decode_line::<ClientRequest>(&line) {
                            Ok(request) => request,
                            Err(error) => { deliver(&clients, Some(id), ServerEvent::Error { code: "bad_request".into(), message: error.to_string() }); continue; }
                        };
                        if matches!(request, ClientRequest::HostHelperRegister { .. } | ClientRequest::HostHelperUnregister { .. }) {
                            if let Some(machines) = host_bridge.handle(id, &wire, request) { deliver(&clients, None, ServerEvent::BridgeMachines { machines }); }
                            continue;
                        }
                        let (reply, mut replies) = mpsc::unbounded_channel();
                        let targets = clients.clone();
                        let announce = matches!(request, ClientRequest::Hello { bridge_machines: true, .. }).then(|| host_bridge.clone());
                        let relay = tokio::spawn(async move {
                            while let Some(event) = replies.recv().await { deliver(&targets, Some(id), event); }
                            // After the `HelloAck`, which clients expect first.
                            if let Some(host_bridge) = announce { announce_machines(&targets, id, &host_bridge); }
                        });
                        let tasks = pending.entry(id).or_default();
                        tasks.retain(|task| !task.is_finished());
                        tasks.push(relay);
                        let watched = match &request { ClientRequest::WatchSession { session_id, .. } => Some(session_id.clone()), _ => None };
                        match &request {
                            ClientRequest::WatchSession { session_id, source_path, agent, skip_initial_history } => {
                                let existing = daemon.watch_mgr.is_watching(session_id);
                                clients.lock().unwrap().get_mut(&id).unwrap().watched_sessions.insert(session_id.clone());
                                if existing {
                                    daemon.process_mgr.replay_permissions(session_id);
                                    daemon.process_mgr.replay_queued_prompts(session_id);
                                    if *skip_initial_history {
                                        // The client already asked for the history itself, so replay
                                        // nothing and skip the unbounded `ReadHistory` conversion.
                                        if daemon.process_mgr.is_session_busy(session_id) {
                                            let session_id = session_id.clone();
                                            let reply = reply.clone();
                                            let _ = daemon.interactive_tx.send(Box::new(move || {
                                                let _ = reply.send(ServerEvent::HistoryAppend { working: Some(true), session_id, messages: Vec::new(), latest_offset: None, todos: Vec::new(), probe_sha256: None });
                                            }));
                                        }
                                        continue;
                                    }
                                    request = ClientRequest::ReadHistory { session_id: session_id.clone(), source_path: source_path.clone(), agent: *agent, tail: Some(200), before_offset: None, max_bytes: Some(crate::providers::DEFAULT_HISTORY_MAX_BYTES), known_probe: None };
                                }
                            }
                            ClientRequest::UnwatchSession { session_id } => {
                                let removed = {
                                    let mut clients = clients.lock().unwrap();
                                    let client = clients.get_mut(&id).unwrap();
                                    match session_id {
                                        Some(id) => { client.watched_sessions.remove(id); vec![id.clone()] }
                                        None => client.watched_sessions.drain().collect(),
                                    }
                                };
                                for session in removed { release_session(&clients, &mut daemon, &session); }
                                continue;
                            }
                            ClientRequest::Hello { queue_snapshots, .. } => {
                                let mut clients = clients.lock().unwrap();
                                let client = clients.get_mut(&id).unwrap();
                                client.queue_snapshots = *queue_snapshots;
                                // `announce_machines` turns it on.
                                client.bridge_machines = false;
                            }
                            ClientRequest::WatchDirectory => { clients.lock().unwrap().get_mut(&id).unwrap().watching_directory = true; }
                            ClientRequest::UnwatchDirectory => {
                                clients.lock().unwrap().get_mut(&id).unwrap().watching_directory = false;
                                if !clients.lock().unwrap().values().any(|c| c.watching_directory) { daemon.watch_mgr.unwatch_directory(); }
                                continue;
                            }
                            ClientRequest::BrowserBind { session_id, binding_id } => { clients.lock().unwrap().get_mut(&id).unwrap().browser_bindings.insert((session_id.clone(), binding_id.clone())); }
                            ClientRequest::BrowserUnbind { session_id, binding_id } => { clients.lock().unwrap().get_mut(&id).unwrap().browser_bindings.remove(&(session_id.clone(), binding_id.clone())); }
                            _ => {}
                        }
                        daemon.handle(request, reply.clone()).await;
                        if let Some(session_id) = watched.filter(|session| daemon.process_mgr.is_session_busy(session)) {
                            let _ = daemon.interactive_tx.send(Box::new(move || {
                                let _ = reply.send(ServerEvent::HistoryAppend { working: Some(true), session_id, messages: Vec::new(), latest_offset: None, todos: Vec::new(), probe_sha256: None });
                            }));
                        }
                    }
                }
                if clients.lock().unwrap().is_empty() { idle.as_mut().reset(tokio::time::Instant::now() + grace); }
            }
        }
    }
    daemon.shutdown().await;
    for tasks in pending.into_values() {
        for task in tasks {
            let _ = task.await;
        }
    }
    clients.lock().unwrap().clear();
    host_bridge.clear();
    drop(inputs);
    // In particular, flush the replacement acknowledgement before dropping the runtime.
    for mut task in connections {
        if tokio::time::timeout(Duration::from_millis(250), &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
    Ok(pending_replace)
}

fn release_session(clients: &Clients, daemon: &mut Daemon, session: &str) {
    if !clients
        .lock()
        .unwrap()
        .values()
        .any(|c| c.watched_sessions.contains(session))
    {
        daemon.watch_mgr.unwatch_session(Some(session));
    }
}

fn disconnect(clients: &Clients, id: ClientId, daemon: &mut Daemon) {
    let Some(client) = clients.lock().unwrap().remove(&id) else {
        return;
    };
    for session in client.watched_sessions {
        release_session(clients, daemon, &session);
    }
    if !clients
        .lock()
        .unwrap()
        .values()
        .any(|c| c.watching_directory)
    {
        daemon.watch_mgr.unwatch_directory();
    }
    for (session_id, binding_id) in client.browser_bindings {
        daemon.browser_bridge.handle(ClientRequest::BrowserUnbind {
            session_id,
            binding_id,
        });
    }
}

#[cfg(test)]
mod room_tests {
    use super::*;

    #[test]
    fn room_appends_reach_all_clients_without_session_subscriptions() {
        let clients: Clients = Arc::new(Mutex::new(HashMap::new()));
        let mut receivers = Vec::new();
        for id in [1, 2, 3] {
            let (tx, rx) = mpsc::channel(8);
            let (disconnect, _) = mpsc::unbounded_channel();
            clients.lock().unwrap().insert(
                id,
                ClientConn {
                    tx,
                    disconnect,
                    watching_directory: false,
                    watched_sessions: HashSet::new(),
                    browser_bindings: HashSet::new(),
                    queue_snapshots: false,
                    bridge_machines: false,
                },
            );
            receivers.push(rx);
        }
        let event = ServerEvent::RoomMessageAppend {
            room_id: "room".into(),
            message: multibot_proto::RoomMessage {
                id: "message".into(),
                room_id: "room".into(),
                seq: 1,
                sender_kind: multibot_proto::RoomSenderKind::Agent,
                sender_session_id: Some("agent".into()),
                sender_name: "Agent".into(),
                sender_agent: Some(multibot_proto::AgentKind::Pi),
                text: "Ready".into(),
                targets: Vec::new(),
                timestamp_ms: 42,
            },
        };
        deliver(&clients, None, event.clone());
        for receiver in &mut receivers {
            assert_eq!(
                multibot_proto::decode_line::<ServerEvent>(&receiver.try_recv().unwrap()).unwrap(),
                event
            );
            assert!(receiver.try_recv().is_err());
        }
        let history = ServerEvent::RoomHistory {
            room_id: "room".into(),
            messages: Vec::new(),
        };
        deliver(&clients, Some(1), history.clone());
        assert_eq!(
            multibot_proto::decode_line::<ServerEvent>(&receivers[0].try_recv().unwrap()).unwrap(),
            history
        );
        assert!(receivers[1].try_recv().is_err());
        assert!(receivers[2].try_recv().is_err());
    }
}
