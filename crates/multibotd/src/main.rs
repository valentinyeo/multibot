#[cfg(unix)]
mod browser_bridge;
mod board_pulse;
mod cli_versions;
mod commands;
#[cfg(unix)]
mod computer_browser;
mod continuity;
mod crash;
mod feedback;
#[cfg(unix)]
mod host_bridge;
#[cfg(any(windows, test))]
mod host_bridge_client;
mod host_helper;
mod hub;
mod peers;
mod proactive;
mod process;
mod project_dirs;
mod providers;
mod rooms;
mod search;
mod secrets;
mod server_workspaces;
mod sessions;
mod shell_watch;
mod subworkers;
mod subworkers_native;
mod usage_limits;
mod voice_transcript;
mod voice_turn;
mod watcher;

use anyhow::Result;
use multibot_proto::{ClientRequest, PROTOCOL_VERSION, ServerEvent, build_version, decode_line};
use process::ProcessManager;
use providers::{
    ArchiveStore, DiscoveryContext, LiveActivity, MetadataStore, discover_live_sessions_with_ctx,
    now_ms,
};
use search::{SearchError, search_history};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;
use watcher::{DiskJob, WatchManager, spawn_disk_lane};

/// At most one background `gh api` refresh runs across concurrent project dir requests.
static GITHUB_REPOS_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn main() -> Result<()> {
    share_one_malloc_arena();
    #[cfg(unix)]
    if let Some(home) = dirs::home_dir()
        && std::env::current_exe().ok().as_deref()
            == Some(home.join(".multibot/multibotd").as_path())
    {
        ensure_cli_alias(&home);
    }
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().is_some_and(|arg| arg == "sessions") {
            return sessions::cli(&args[1..]);
        }
        #[cfg(unix)]
        {
            if args.first().is_some_and(|arg| arg == "browser") {
                return browser_bridge::cli(&args[1..]);
            }
            if args.first().is_some_and(|arg| arg == "host-helper") {
                return host_bridge::cli(&args[1..]);
            }
            if args.first().is_some_and(|arg| arg == "--bridge-stdio") {
                let [_, machine] = args.as_slice() else {
                    anyhow::bail!("Usage: multibotd --bridge-stdio <machine>");
                };
                return host_bridge::bridge_stdio_cli(machine);
            }
        }
        #[cfg(windows)]
        if args.first().is_some_and(|arg| arg == "--host-bridge") {
            return host_bridge_client::run();
        }
        // Feedback is recorded on every host, including one without a session socket.
        if args.first().is_some_and(|arg| arg == "feedback") {
            return feedback::cli(&args[1..]);
        }
        if args.first().is_some_and(|arg| arg == "usage-limits") {
            return usage_limits::cli(&args[1..]);
        }
    }
    if std::env::args()
        .skip(1)
        .any(|a| a == "--version" || a == "-V")
    {
        println!("multibotd {}", build_version());
        return Ok(());
    }

    if std::env::args().any(|a| a == "--hub") {
        return hub::run();
    }
    if std::env::args().any(|a| a == hub::ENSURE_FLAG) {
        return hub::ensure_running();
    }
    if std::env::var("MULTIBOT_DISABLE_HUB").as_deref() != Ok("1") {
        match hub::connect() {
            Ok(stream) => return hub::bridge(stream),
            Err(err) => eprintln!("Shared hub unavailable, using direct stdio: {err:#}"),
        }
    }

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ServerEvent>();
    let stdout_handle = std::thread::Builder::new()
        .name("stdout-writer".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let stdout = std::io::stdout();
            let mut writer = BufWriter::with_capacity(8 * 1024, stdout.lock());
            while let Some(ev) = out_rx.blocking_recv() {
                if serde_json::to_writer(&mut writer, &ev).is_err() {
                    break;
                }
                if writer.write_all(b"\n").is_err() {
                    break;
                }
                if writer.flush().is_err() {
                    break;
                }
            }
        })?;

    let (disk_tx, disk_handle) = spawn_disk_lane(
        std::thread::Builder::new()
            .name("disk-worker".into())
            .stack_size(1024 * 1024),
    )?;
    let (interactive_tx, interactive_handle) = spawn_disk_lane(
        std::thread::Builder::new()
            .name("stdio-interactive".into())
            .stack_size(512 * 1024),
    )?;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let res = rt.block_on(async_main(out_tx, disk_tx, interactive_tx));
    // Dropping `rt` cancels any detached background tasks so every clone of the lane senders and
    // `out_tx` is released; the worker threads then drain all pending responses and exit cleanly.
    drop(rt);
    let _ = disk_handle.join();
    let _ = interactive_handle.join();
    let _ = stdout_handle.join();
    res
}

/// Makes every daemon thread allocate from one heap.
///
/// glibc gives each new thread its own arena, and an arena keeps the pages it frees. With two disk
/// lanes that would hold two copies of the page buffers history reads need, against a 10 MB budget.
fn share_one_malloc_arena() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 32 * 1024);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 32 * 1024);
        libc::mallopt(libc::M_TOP_PAD, 0);
    }
}

#[cfg(unix)]
fn ensure_cli_alias(home: &std::path::Path) {
    let bin = home.join(".local/bin");
    if !bin.is_dir() {
        return;
    }
    let alias = bin.join("multibot");
    match std::fs::symlink_metadata(&alias) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if std::fs::read_link(&alias).ok().as_deref()
                == Some(home.join(".multibot/multibotd").as_path())
            {
                return;
            }
            if std::fs::remove_file(&alias).is_err() {
                return;
            }
        }
        Ok(_) => return,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return,
    }
    let _ = std::os::unix::fs::symlink(home.join(".multibot/multibotd"), alias);
}

async fn async_main(
    out_tx: mpsc::UnboundedSender<ServerEvent>,
    disk_tx: std::sync::mpsc::Sender<DiskJob>,
    interactive_tx: std::sync::mpsc::Sender<DiskJob>,
) -> Result<()> {
    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<String>();
    let stdin_handle = std::thread::Builder::new()
        .name("stdin-reader".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut reader = BufReader::with_capacity(8 * 1024, stdin.lock());
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if in_tx.send(std::mem::take(&mut line)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        })?;

    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let hash = compute_binary_hash();
    let mut daemon = Daemon::new(home, hash, out_tx.clone(), disk_tx, interactive_tx).await?;
    while let Some(line) = in_rx.recv().await {
        if line.trim().is_empty() {
            continue;
        }
        match decode_line::<ClientRequest>(&line) {
            Ok(req) => {
                let wants_machines = matches!(
                    req,
                    ClientRequest::Hello {
                        bridge_machines: true,
                        ..
                    }
                );
                daemon.handle(req, out_tx.clone()).await;
                // Laptops register with a hub, so a daemon without one never has any.
                if wants_machines {
                    let machines = Vec::new();
                    let _ = out_tx.send(ServerEvent::BridgeMachines { machines });
                }
            }
            Err(err) => {
                let _ = out_tx.send(ServerEvent::Error {
                    code: "bad_request".into(),
                    message: format!("Invalid request JSON: {err}"),
                });
            }
        }
    }
    daemon.shutdown().await;
    let _ = stdin_handle.join();
    Ok(())
}

struct Daemon {
    home: PathBuf,
    binary_hash: String,
    hostname: String,
    /// Weak, so work that outlives the daemon never keeps its output open.
    events: mpsc::WeakUnboundedSender<ServerEvent>,
    process_mgr: Arc<ProcessManager>,
    proactive_mgr: proactive::ProactiveManager,
    sessions: sessions::Sessions,
    rooms: rooms::Rooms,
    watch_mgr: WatchManager,
    /// Background work: session lists, sidebar scans, search. One job can take seconds.
    disk_tx: std::sync::mpsc::Sender<DiskJob>,
    /// Reads for the chat on screen. Nothing slow may be queued here.
    interactive_tx: std::sync::mpsc::Sender<DiskJob>,
    voice_pool: Option<voice_turn::VoiceTurnPool>,
    host_helper: host_helper::HostHelper,
    #[cfg(unix)]
    browser_bridge: browser_bridge::BrowserBridge,
    #[cfg(unix)]
    _browser_socket: Option<browser_bridge::SocketGuard>,
    _session_socket: Option<sessions::SocketGuard>,
}

impl Daemon {
    async fn new(
        home: PathBuf,
        binary_hash: String,
        events: mpsc::UnboundedSender<ServerEvent>,
        disk_tx: std::sync::mpsc::Sender<DiskJob>,
        interactive_tx: std::sync::mpsc::Sender<DiskJob>,
    ) -> Result<Self> {
        #[cfg(unix)]
        let browser_bridge = browser_bridge::BrowserBridge::default();
        #[cfg(unix)]
        let browser_socket = browser_bridge
            .listen(&home, events.clone())
            .map_err(|error| {
                eprintln!("Browser control socket unavailable: {error:#}");
            })
            .ok();
        let hostname = read_hostname();

        let process_mgr = ProcessManager::new(home.clone(), events.clone());
        let sessions =
            sessions::Sessions::new(home.clone(), Arc::clone(&process_mgr), disk_tx.clone());
        let rooms = rooms::Rooms::new(
            home.clone(),
            sessions.clone(),
            process_mgr.clone(),
            events.clone(),
        );
        let session_socket = sessions
            .listen()
            .await
            .map_err(|error| {
                eprintln!("Session control socket unavailable: {error:#}");
            })
            .ok();
        let watch_mgr = WatchManager::with_disk_lanes(
            home.clone(),
            events.clone(),
            Arc::clone(&process_mgr),
            disk_tx.clone(),
            interactive_tx.clone(),
        );
        // A prompt queued before the last restart still belongs to its chat. Send it now that
        // the daemon can host the agent again.
        process_mgr.resume_persisted_queues();
        let proactive_mgr = proactive::ProactiveManager::new(
            home.clone(),
            Arc::clone(&process_mgr),
            sessions.clone(),
        );

        Ok(Self {
            home,
            binary_hash,
            hostname,
            events: events.downgrade(),
            process_mgr,
            proactive_mgr,
            sessions,
            rooms,
            watch_mgr,
            disk_tx,
            interactive_tx,
            voice_pool: None,
            host_helper: host_helper::HostHelper::new(),
            #[cfg(unix)]
            browser_bridge,
            #[cfg(unix)]
            _browser_socket: browser_socket,
            _session_socket: session_socket,
        })
    }

    async fn handle(&mut self, req: ClientRequest, out_tx: mpsc::UnboundedSender<ServerEvent>) {
        let Self {
            home,
            binary_hash,
            hostname,
            events,
            process_mgr,
            proactive_mgr,
            sessions,
            watch_mgr,
            disk_tx,
            interactive_tx,
            voice_pool,
            host_helper,
            ..
        } = self;
        #[cfg(unix)]
        let browser_bridge = &self.browser_bridge;
        match req {
            request @ (ClientRequest::ListRooms
            | ClientRequest::CreateRoom { .. }
            | ClientRequest::UpdateRoomMembers { .. }
            | ClientRequest::DeleteRoom { .. }
            | ClientRequest::GetRoomHistory { .. }
            | ClientRequest::SendRoomMessage { .. }) => {
                Box::pin(self.rooms.handle(request, out_tx)).await
            }
            ClientRequest::ReportCrash {
                report_id,
                payload_json,
            } => {
                let home = home.clone();
                let tx = out_tx.clone();
                let _ = disk_tx.send(Box::new(move || {
                    match crash::record(&home, &report_id, &payload_json) {
                        Ok(()) => {
                            let _ = tx.send(ServerEvent::CrashRecorded { report_id });
                        }
                        Err(err) => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "crash_report_failed".into(),
                                message: err.to_string(),
                            });
                        }
                    }
                }));
            }

            request @ (ClientRequest::BrowserBind { .. }
            | ClientRequest::BrowserUnbind { .. }
            | ClientRequest::BrowserResult { .. }) => {
                #[cfg(unix)]
                browser_bridge.handle(request);
                #[cfg(not(unix))]
                let _ = request;
            }
            ClientRequest::Hello {
                queue_snapshots, ..
            } => {
                if queue_snapshots {
                    process_mgr.enable_queue_snapshots();
                }
                let _ = out_tx.send(ServerEvent::HelloAck {
                    protocol_version: PROTOCOL_VERSION,
                    daemon_version: build_version().to_string(),
                    hostname: hostname.clone(),
                    pid: std::process::id(),
                    binary_hash: binary_hash.clone(),
                });
            }
            ClientRequest::Ping { nonce } => {
                let _ = out_tx.send(ServerEvent::Pong {
                    nonce,
                    server_time_ms: now_ms(),
                });
            }
            // Desktop shares the user's other hosts once per connection. A bad file write is a
            // warning, never a dead daemon.
            ClientRequest::SyncPeers {
                self_name,
                peers: peer_hosts,
            } => save_peers_cold(home.as_path(), self_name, peer_hosts),
            ClientRequest::GetRepoFavicon { cwd } => {
                let home = home.clone();
                let tx = out_tx.clone();
                let _ = disk_tx.send(Box::new(move || {
                    let favicon = providers::repo_favicon::resolve(&home, &cwd);
                    let _ = tx.send(ServerEvent::RepoFavicon {
                        cwd,
                        hash: favicon.as_ref().map(|f| f.sha256.clone()),
                        ext: favicon.as_ref().map(|f| f.ext.clone()),
                        data_base64: favicon.as_ref().map(|f| f.data_base64.clone()),
                    });
                }));
            }
            ClientRequest::ListProjectDirs => {
                let home = home.clone();
                let tx = out_tx.clone();
                let runtime = tokio::runtime::Handle::current();
                let _ = disk_tx.send(Box::new(move || {
                    let (directories, git_remotes) =
                        project_dirs::list_project_dirs_with_remotes(&home);
                    let (cached_repos, is_fresh) =
                        project_dirs::load_cached_github_repos(&home, now_ms());
                    let _ = tx.send(ServerEvent::ProjectDirs {
                        directories: directories.clone(),
                        git_remotes: git_remotes.clone(),
                        github_repos: cached_repos.clone(),
                    });
                    if is_fresh
                        || !project_dirs::has_gh_auth_config(&home)
                        || GITHUB_REPOS_REFRESH_IN_FLIGHT
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                    {
                        return;
                    }
                    let home = home.clone();
                    let tx = tx.clone();
                    runtime.spawn(async move {
                        let fetched = tokio::task::spawn_blocking(move || {
                            project_dirs::fetch_github_repos(&home)
                        })
                        .await
                        .ok()
                        .flatten();
                        GITHUB_REPOS_REFRESH_IN_FLIGHT.store(false, Ordering::Release);
                        if let Some(repos) = fetched
                            && repos != cached_repos
                        {
                            let _ = tx.send(ServerEvent::ProjectDirs {
                                directories,
                                git_remotes,
                                github_repos: repos,
                            });
                        }
                    });
                }));
            },
            ClientRequest::CreateProjectDir { name, clone_url } => {
                let home_job = home.clone();
                let home_refresh = home.clone();
                let tx = out_tx.clone();
                // Cloning takes seconds, so it never runs on the async event loop.
                tokio::spawn(async move {
                    let job = tokio::task::spawn_blocking(move || {
                        project_dirs::create_or_clone_project_dir(
                            &home_job,
                            &name,
                            clone_url.as_deref(),
                        )
                    })
                    .await;
                    match job {
                        Ok(Ok(outcome)) => {
                            let _ = tx.send(ServerEvent::ProjectDirReady {
                                path: outcome.path,
                                created: outcome.created,
                                cloned: outcome.cloned,
                            });
                            let refreshed = tokio::task::spawn_blocking(move || {
                                let (directories, git_remotes) =
                                    project_dirs::list_project_dirs_with_remotes(&home_refresh);
                                let (github_repos, _) =
                                    project_dirs::load_cached_github_repos(&home_refresh, now_ms());
                                (directories, git_remotes, github_repos)
                            })
                            .await
                            .unwrap_or_default();
                            let _ = tx.send(ServerEvent::ProjectDirs {
                                directories: refreshed.0,
                                git_remotes: refreshed.1,
                                github_repos: refreshed.2,
                            });
                        }
                        Ok(Err(message)) => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "create_project_failed".into(),
                                message,
                            });
                        }
                        Err(error) => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "create_project_failed".into(),
                                message: format!("Project creation task failed: {error}"),
                            });
                        }
                    }
                });
            }
            ClientRequest::ListSessions { limit, .. }
            | ClientRequest::ListLifecycleSessions { limit } => {
                let (include_archived, lifecycle_only) = match req {
                    ClientRequest::ListSessions {
                        include_archived, ..
                    } => (include_archived.unwrap_or(false), false),
                    _ => (true, true),
                };
                let home_c = home.clone();
                let active_ids = process_mgr.active_session_ids();
                let connected_ids = process_mgr.connected_session_ids();
                let active_pids = process_mgr.active_session_pids();
                let mgr = Arc::clone(process_mgr);
                let tx = out_tx.clone();
                let lim = limit.unwrap_or(50);
                let _ = disk_tx.send(Box::new(move || {
                    let metadata = MetadataStore::load(&home_c);
                    let archive = ArchiveStore::load(&home_c);
                    let live = LiveActivity::load(&home_c);
                    let server_workspaces =
                        crate::server_workspaces::ServerWorkspaceIndex::load_default_cached();
                    let ctx = DiscoveryContext {
                        active_session_ids: &active_ids,
                        active_session_pids: &active_pids,
                        connected_session_ids: &connected_ids,
                        metadata: &metadata,
                        archive: &archive,
                        live: &live,
                        include_archived,
                        server_workspaces: &server_workspaces,
                    };
                    let sessions = if lifecycle_only {
                        providers::discover_lifecycle_sessions_with_ctx(&home_c, lim, &ctx)
                    } else {
                        discover_live_sessions_with_ctx(&home_c, lim, &ctx)
                    };
                    mgr.send_sessions_with_permissions(&tx, sessions);
                }));
            }
            ClientRequest::ReadHistory {
                session_id,
                source_path,
                agent,
                tail,
                before_offset,
                max_bytes,
                known_probe,
            } => {
                if agent == multibot_proto::AgentKind::Shell {
                    let _ = out_tx.send(providers::tmux::empty_history(session_id));
                    return;
                }
                let tx = out_tx.clone();
                let history_home = home.clone();
                let _ = interactive_tx.send(Box::new(move || {
                    let path = PathBuf::from(&source_path);
                    match continuity::read_page(
                        &history_home,
                        &session_id,
                        agent,
                        &path,
                        before_offset,
                        max_bytes,
                        tail,
                        known_probe.as_deref(),
                    ) {
                        Ok(page) => {
                            let _ = tx.send(ServerEvent::History {
                                session_id,
                                messages: page.messages,
                                oldest_offset: Some(page.oldest_offset),
                                latest_offset: Some(page.latest_offset),
                                has_more: page.has_more,
                                file_size: Some(page.file_size),
                                file_mtime_ms: Some(page.file_mtime_ms),
                                probe_sha256: Some(page.probe_sha256),
                                todos: page.todos,
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "read_history_failed".into(),
                                message: format!("Failed to read {source_path}: {err}"),
                            });
                        }
                    }
                }));
            }
            ClientRequest::WatchSession {
                session_id,
                source_path,
                agent,
                skip_initial_history,
            } => {
                process_mgr.replay_permissions(&session_id);
                process_mgr.replay_queued_prompts(&session_id);
                let path = PathBuf::from(&source_path);
                if let Err(err) = watch_mgr
                    .watch_session(
                        out_tx.clone(),
                        session_id,
                        path,
                        agent,
                        skip_initial_history,
                    )
                    .await
                {
                    let _ = out_tx.send(ServerEvent::Error {
                        code: "watch_failed".into(),
                        message: format!("Failed to watch {source_path}: {err}"),
                    });
                }
            }
            ClientRequest::UnwatchSession { session_id } => {
                watch_mgr.unwatch_session(session_id.as_deref());
            }
            ClientRequest::WatchDirectory => {
                watch_mgr.watch_directory();
            }
            ClientRequest::UnwatchDirectory => {
                watch_mgr.unwatch_directory();
            }
            ClientRequest::SendPrompt {
                session_id,
                agent,
                cwd,
                text,
                options,
                client_request_id,
            } => {
                Box::pin(handle_send_prompt(
                    home,
                    process_mgr,
                    sessions,
                    disk_tx,
                    out_tx,
                    session_id,
                    agent,
                    cwd,
                    text,
                    options,
                    client_request_id,
                ))
                .await;
            }
            ClientRequest::SwitchShellClient {
                client_id,
                session_id,
            } => {
                process_mgr
                    .switch_shell_client(&out_tx, client_id, session_id)
                    .await;
            }
            ClientRequest::SendCrossSession {
                from_session_id,
                target_session_id,
                text,
            } => {
                // Only Desktop and Android send this, when a human clicks Send: a fresh user turn.
                match sessions
                    .send_from_user(&from_session_id, &target_session_id, &text)
                    .await
                {
                    Ok(detail) => {
                        let _ = out_tx.send(ServerEvent::SendAccepted {
                            queue_id: None,
                            client_request_id: None,
                            session_id: target_session_id,
                            detail: format!("cross_session: {detail}"),
                        });
                    }
                    Err(err) => {
                        let _ = out_tx.send(ServerEvent::Error {
                            code: "cross_session_failed".into(),
                            message: format!("{target_session_id}: {err:#}"),
                        });
                    }
                }
            }
            ClientRequest::RespondPermission {
                session_id,
                request_id,
                decision,
            } => {
                if let Err(err) = process_mgr.respond_permission(&session_id, &request_id, decision)
                {
                    let _ = out_tx.send(ServerEvent::Error {
                        code: "permission_failed".into(),
                        message: err.to_string(),
                    });
                }
            }
            ClientRequest::InterruptSession { session_id, agent } => {
                match sessions
                    .forward_user_operation(
                        &session_id,
                        sessions::UserOperation::Interrupt {
                            session_id: session_id.clone(),
                        },
                    )
                    .await
                {
                    Ok(Some(sessions::OwnerReply::InterruptResult { ok, detail })) => {
                        let _ = out_tx.send(ServerEvent::SessionInterrupted {
                            session_id,
                            ok,
                            detail,
                        });
                    }
                    Ok(None) => {
                        process_mgr.interrupt_session(session_id, agent).await;
                    }
                    result => {
                        let _ = out_tx.send(ServerEvent::Error {
                            code: "interrupt_failed".into(),
                            message: format!(
                                "Owner operation failed: {}",
                                result.err().map_or_else(
                                    || "unexpected response".into(),
                                    |e| e.to_string()
                                )
                            ),
                        });
                    }
                }
            }
            ClientRequest::SteerSession {
                session_id,
                agent,
                cwd,
                text,
                options,
            } => {
                sessions.user_turn(&session_id);
                match sessions
                    .forward_user_operation(
                        &session_id,
                        sessions::UserOperation::Steer {
                            session_id: session_id.clone(),
                            agent,
                            cwd: cwd.clone(),
                            text: text.clone(),
                            options: options.clone(),
                        },
                    )
                    .await
                {
                    Ok(Some(sessions::OwnerReply::PromptStatus { id, status, detail })) => {
                        let preview = matches!(status.as_str(), "queued" | "forcing")
                            .then(|| multibot_proto::queued_prompt_preview(&text));
                        let _ = out_tx.send(ServerEvent::PromptStatus {
                            session_id,
                            message_id: id,
                            status,
                            detail,
                            preview,
                        });
                    }
                    Ok(None) => {
                        process_mgr
                            .steer_session(session_id, agent, cwd, text, options)
                            .await;
                    }
                    result => {
                        let _ = out_tx.send(ServerEvent::Error {
                            code: "steer_failed".into(),
                            message: format!(
                                "Owner operation failed: {}",
                                result.err().map_or_else(
                                    || "unexpected response".into(),
                                    |e| e.to_string()
                                )
                            ),
                        });
                    }
                }
            }
            ClientRequest::ForceSendQueuedPrompt {
                session_id,
                message_id,
            } => {
                sessions.user_turn(&session_id);
                match sessions
                    .forward_user_operation(
                        &session_id,
                        sessions::UserOperation::ForceSendQueued {
                            session_id: session_id.clone(),
                            prompt_id: message_id.clone(),
                        },
                    )
                    .await
                {
                    Ok(Some(sessions::OwnerReply::PromptStatus { id, status, detail })) => {
                        let _ = out_tx.send(ServerEvent::PromptStatus {
                            session_id,
                            message_id: id,
                            status,
                            detail,
                            preview: None,
                        });
                    }
                    Ok(None) => {
                        process_mgr
                            .force_send_queued_prompt(session_id, message_id)
                            .await;
                    }
                    result => {
                        let _ = out_tx.send(ServerEvent::Error {
                            code: "force_send_failed".into(),
                            message: format!(
                                "Owner operation failed: {}",
                                result.err().map_or_else(
                                    || "unexpected response".into(),
                                    |e| e.to_string()
                                )
                            ),
                        });
                    }
                }
            }
            ClientRequest::CancelQueuedPrompt {
                session_id,
                message_id,
            } => {
                match sessions
                    .forward_user_operation(
                        &session_id,
                        sessions::UserOperation::CancelQueued {
                            session_id: session_id.clone(),
                            prompt_id: message_id.clone(),
                        },
                    )
                    .await
                {
                    Ok(Some(sessions::OwnerReply::QueuedCancelled { cancelled })) => {
                        let _ = out_tx.send(ServerEvent::PromptStatus {
                            session_id,
                            message_id,
                            status: if cancelled { "cancelled" } else { "not_found" }.into(),
                            detail: if cancelled {
                                "removed from queue"
                            } else {
                                "prompt not queued or already dispatched"
                            }
                            .into(),
                            preview: None,
                        });
                    }
                    Ok(None) => {
                        process_mgr.cancel_queued_prompt(session_id, message_id);
                    }
                    result => {
                        let _ = out_tx.send(ServerEvent::Error {
                            code: "cancel_failed".into(),
                            message: format!(
                                "Owner operation failed: {}",
                                result.err().map_or_else(
                                    || "unexpected response".into(),
                                    |e| e.to_string()
                                )
                            ),
                        });
                    }
                }
            }
            ClientRequest::ListHarnesses => {
                process_mgr.recycle_stale_agy_acp_hosts();
                cli_versions::reply_harnesses(home, &out_tx, events.clone())
            }
            ClientRequest::GetUsageLimits { refresh } => {
                process_mgr.recycle_stale_agy_acp_hosts();
                usage_limits::reply_in_background(home, hostname, out_tx, refresh)
            }
            ClientRequest::SetAgentUsageLimitsVisible { enabled } => {
                usage_limits::set_agent_visibility(home, enabled)
            }
            ClientRequest::SwitchHarness {
                session,
                target,
                context,
            } => {
                let previous_id = session.id.clone();
                let switched = process_mgr
                    .switch_harness(&out_tx, session, target, context)
                    .await;
                if let Err(err) = &switched {
                    let _ = out_tx.send(ServerEvent::Error {
                        code: "switch_harness_failed".into(),
                        message: err.to_string(),
                    });
                } else if let Err(err) = sessions
                    .forward_user_operation(
                        &previous_id,
                        sessions::UserOperation::ArchiveStop {
                            session_id: previous_id.clone(),
                        },
                    )
                    .await
                {
                    let _ = out_tx.send(ServerEvent::Error {
                        code: "switch_harness_stop_failed".into(),
                        message: err.to_string(),
                    });
                }
                // Another harness gets a new chat id and archives this one, so the schedule moved
                // to the new id. A same-harness restart keeps the id, and with it the schedule.
                if ArchiveStore::load(home).is_archived(&previous_id) {
                    proactive_mgr.disable_session(&previous_id);
                }
                if let Ok(session_id) = switched
                    && session_id != previous_id
                {
                    proactive_mgr.adopt_session(&session_id);
                }
            }
            ClientRequest::ForkSession {
                session,
                context,
                title,
                options,
            } => {
                let source_id = session.id.clone();
                let _ = out_tx.send(
                    match process_mgr.fork_session(session, context, title, options) {
                        Ok(session) => ServerEvent::SessionForked { source_id, session },
                        Err(err) => ServerEvent::Error {
                            code: "fork_session_failed".into(),
                            message: err.to_string(),
                        },
                    },
                );
            }
            ClientRequest::SpawnSession {
                agent,
                cwd,
                title,
                initial_prompt,
                options,
            } => {
                process_mgr
                    .spawn_session(&out_tx, agent, cwd, title, initial_prompt, options)
                    .await;
            }
            ClientRequest::RenameSession {
                session_id,
                agent,
                source_path,
                title,
            } => {
                process_mgr.rename_session(&out_tx, session_id, agent, source_path, title);
            }
            ClientRequest::SetSessionOptions {
                session_id,
                agent,
                source_path,
                options,
            } => {
                process_mgr.set_session_options(
                    &out_tx,
                    session_id,
                    agent,
                    source_path,
                    options,
                );
            }
            ClientRequest::SetSessionProactive {
                session_id,
                agent,
                source_path,
                proactive,
                run_now,
            } => proactive_mgr.set_session_proactive(
                &out_tx,
                session_id,
                agent,
                source_path,
                proactive,
                run_now,
            ),
            ClientRequest::ArchiveSession {
                session_id,
                agent,
                source_path,
                kill_process,
            } => {
                if kill_process {
                    match sessions
                        .forward_user_operation(
                            &session_id,
                            sessions::UserOperation::ArchiveStop {
                                session_id: session_id.clone(),
                            },
                        )
                        .await
                    {
                        Ok(None | Some(sessions::OwnerReply::Stopped)) => {}
                        result => {
                            let _ = out_tx.send(ServerEvent::Error {
                                code: "archive_failed".into(),
                                message: format!(
                                    "Owner operation failed: {}",
                                    result.err().map_or_else(
                                        || "unexpected response".into(),
                                        |e| e.to_string()
                                    )
                                ),
                            });
                            return;
                        }
                    }
                }
                // Free the session's VPS Computer Chrome tabs; a no-op unless it leased any.
                #[cfg(unix)]
                tokio::spawn(computer_browser::close_archived_session_tabs(
                    home.clone(),
                    session_id.clone(),
                ));
                if kill_process {
                    proactive_mgr.disable_session(&session_id);
                }
                process_mgr
                    .archive_session(&out_tx, session_id, agent, source_path, kill_process)
                    .await;
            }
            ClientRequest::UnarchiveSession { session_id } => {
                process_mgr.unarchive_session(&out_tx, session_id);
            }
            ClientRequest::RewindSession {
                session_id,
                agent,
                source_path,
                message_id,
            } => {
                // Detached: an `agy acp` fork or `codex app-server` revert can take a minute.
                let mgr = Arc::clone(process_mgr);
                let sessions = sessions.clone();
                let tx = out_tx.clone();
                tokio::spawn(async move {
                    // Nothing stops or changes before the request is known to be good.
                    let plan = match mgr
                        .prepare_rewind(&session_id, agent, &source_path, &message_id)
                        .await
                    {
                        Ok(plan) => plan,
                        Err(err) => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "rewind_failed".into(),
                                message: format!("{err:#}"),
                            });
                            return;
                        }
                    };
                    // A chat another daemon instance runs is stopped there first.
                    match sessions
                        .forward_user_operation(
                            &session_id,
                            sessions::UserOperation::ArchiveStop {
                                session_id: session_id.clone(),
                            },
                        )
                        .await
                    {
                        Ok(None | Some(sessions::OwnerReply::Stopped)) => {}
                        result => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "rewind_failed".into(),
                                message: format!(
                                    "Could not stop the chat before rewinding: {}",
                                    result.err().map_or_else(
                                        || "unexpected response".into(),
                                        |e| e.to_string()
                                    )
                                ),
                            });
                            return;
                        }
                    }
                    mgr.rewind_session(&tx, session_id, agent, source_path, plan)
                        .await;
                });
            }
            ClientRequest::SearchHistory {
                request_id,
                session_id,
                source_path,
                agent,
                query,
            } => {
                let tx = out_tx.clone();
                let _ = disk_tx.send(Box::new(move || {
                    let path = PathBuf::from(&source_path);
                    match search_history(request_id, session_id, &path, agent, &query) {
                        Ok(ev) => {
                            let _ = tx.send(ev);
                        }
                        Err(SearchError::InvalidQuery(msg)) => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "invalid_query".into(),
                                message: msg,
                            });
                        }
                        Err(SearchError::Io(err)) => {
                            let _ = tx.send(ServerEvent::Error {
                                code: "search_failed".into(),
                                message: format!("Failed to search {source_path}: {err}"),
                            });
                        }
                    }
                }));
            }
            ClientRequest::ListCommands { agent, cwd } => {
                let home_c = home.clone();
                let tx = out_tx.clone();
                let _ = disk_tx.send(Box::new(move || {
                    let cwd_path = cwd.as_deref().map(PathBuf::from);
                    let items = commands::list_commands(&home_c, agent, cwd_path.as_deref());
                    let _ = tx.send(ServerEvent::Commands { agent, cwd, items });
                }));
            }
            ClientRequest::VoiceTurn {
                request_id,
                target_session_id,
                prompt,
                cwd,
                model,
                effort,
                images,
            } => voice_turn::spawn_in_pool(
                voice_pool,
                home,
                out_tx,
                request_id,
                target_session_id,
                prompt,
                cwd,
                model,
                effort,
                images,
            ),
            ClientRequest::HostHelper { id, command } => {
                host_helper.dispatch(id, command, hostname, out_tx);
            }
            // The hub answers these itself. A daemon without one has no socket for agents to call.
            ClientRequest::HostHelperRegister { .. }
            | ClientRequest::HostHelperUnregister { .. }
            | ClientRequest::HostHelperReply { .. } => refuse_host_bridge(&out_tx),
            // Only an answer to a stream the hub opened, so without a hub there is nothing to do.
            ClientRequest::BridgeStreamData { .. } | ClientRequest::BridgeStreamClose { .. } => {}
            ClientRequest::SaveVoiceTranscript {
                session_id,
                session_title,
                turns,
            } => voice_transcript::save_in_background(
                home,
                disk_tx,
                &out_tx,
                session_id,
                session_title,
                turns,
            ),
            ClientRequest::StageSecrets {
                request_id,
                secrets,
            } => secrets::stage_in_background(home, out_tx, request_id, secrets),
        }
    }

    async fn shutdown(&mut self) {
        self.proactive_mgr.shutdown().await;
        if let Some(pool) = &self.voice_pool {
            pool.shutdown().await;
        }
        self.watch_mgr.shutdown().await;
        self.process_mgr.shutdown().await;
    }
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
async fn handle_send_prompt(
    home: &std::path::Path,
    process_mgr: &Arc<ProcessManager>,
    sessions: &sessions::Sessions,
    disk_tx: &std::sync::mpsc::Sender<DiskJob>,
    out_tx: mpsc::UnboundedSender<ServerEvent>,
    session_id: String,
    agent: multibot_proto::AgentKind,
    cwd: Option<String>,
    text: String,
    options: Option<multibot_proto::SessionOptions>,
    client_request_id: Option<String>,
) {
    sessions.user_turn(&session_id);
    // A person typing through any device counts as human activity for `Frequent`,
    // whichever host it reaches. Automated cross-session and cron turns replayed
    // through this same request never count.
    let human = providers::classify_user_turn(&text) == multibot_proto::TurnOrigin::Human;
    if human {
        let home = home.to_path_buf();
        let session = session_id.clone();
        let ts_ms = now_ms();
        let _ = disk_tx.send(Box::new(move || {
            if let Err(err) = MetadataStore::update(&home, |store| {
                store.record_human_input(&session, ts_ms)
            }) {
                eprintln!("record human input failed: {err:#}");
            }
        }));
    }
    let pending_fyi = if human && voice_transcript::accepts_fyi(agent, &text) {
        voice_transcript::take_pending_fyi(home, &session_id)
    } else {
        None
    };
    let prompt_text = match &pending_fyi {
        Some(fyi) => fyi.attach(&text),
        None => text.clone(),
    };
    let result = async {
        match sessions
            .forward_user_operation(
                &session_id,
                sessions::UserOperation::UserSend {
                    session_id: session_id.clone(),
                    agent,
                    text: prompt_text.clone(),
                    cwd: cwd.clone(),
                    options: options.clone(),
                    client_request_id: client_request_id.clone(),
                },
            )
            .await?
        {
            Some(sessions::OwnerReply::PromptAccepted { detail, queue_id }) => {
                Ok((detail, queue_id))
            }
            Some(_) => anyhow::bail!("Unexpected owner response"),
            None => {
                process_mgr
                    .send_prompt(
                        &session_id,
                        agent,
                        cwd.as_deref(),
                        &prompt_text,
                        options,
                        None,
                    )
                    .await
            }
        }
    }
    .await;
    match result {
        Ok((detail, queue_id)) => {
            if let Some(id) = &queue_id {
                let _ = out_tx.send(ServerEvent::PromptStatus {
                    session_id: session_id.clone(),
                    message_id: id.clone(),
                    status: "queued".into(),
                    detail: detail.clone(),
                    preview: Some(multibot_proto::queued_prompt_preview(&text)),
                });
            }
            let _ = out_tx.send(ServerEvent::SendAccepted {
                queue_id,
                client_request_id,
                session_id,
                detail,
            });
        }
        Err(err) => {
            if let Some(fyi) = pending_fyi {
                voice_transcript::restore_pending_fyi(home, &session_id, fyi);
            }
            let _ = out_tx.send(ServerEvent::Error {
                code: "send_failed".into(),
                message: format!("Failed to send prompt: {err:#}"),
            });
        }
    }
}

/// Computes the 12-char lowercase hex SHA-256 prefix of the running daemon binary
/// (matching `multibot_core::daemon_deploy::sha256_prefix_12`), streaming in 64 KiB chunks.
fn compute_binary_hash() -> String {
    if let Some(baked) = option_env!("MULTIBOT_BINARY_HASH")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return baked.chars().take(12).collect();
    }
    let Ok(exe_path) = std::env::current_exe() else {
        return String::new();
    };
    let Ok(mut file) = std::fs::File::open(exe_path) else {
        return String::new();
    };
    let mut hasher = Sha256::new();
    // Small chunks keep the daemon's peak RSS down: this buffer is fully written by the first
    // read, and the daemon pays for it on whichever stack calls it during startup.
    let mut buf = [0u8; 8 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return String::new(),
        }
    }
    let digest = hasher.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5]
    )
}

/// Saves the peer hosts Desktop shares once per connection, out of line.
///
/// Serializing a host list and writing a file must never sit inside the daemon's async request
/// handler, whose frame a daemon carries for every client request. A bad write is a warning, never
/// a dead daemon.
#[cold]
#[inline(never)]
fn save_peers_cold(
    home: &std::path::Path,
    self_name: String,
    peers: Vec<multibot_proto::PeerHost>,
) {
    if let Err(error) = peers::PeerRegistry::save(home, self_name, peers) {
        eprintln!("Cannot save peer hosts: {error:#}");
    }
}

#[cold]
#[inline(never)]
fn refuse_host_bridge(out_tx: &mpsc::UnboundedSender<ServerEvent>) {
    let _ = out_tx.send(ServerEvent::Error {
        code: "host_bridge_unavailable".into(),
        message: "This daemon runs without the shared hub".into(),
    });
}

fn read_hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "unknown-host".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn sessions_cli_alias_preserves_real_files_and_repairs_symlinks() {
        let home = std::env::temp_dir().join(format!("multibot-cli-alias-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        let alias = home.join(".local/bin/multibot");
        std::fs::write(&alias, "user binary").unwrap();
        ensure_cli_alias(&home);
        assert_eq!(std::fs::read_to_string(&alias).unwrap(), "user binary");
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink("missing", &alias).unwrap();
        ensure_cli_alias(&home);
        assert_eq!(
            std::fs::read_link(&alias).unwrap(),
            home.join(".multibot/multibotd")
        );
        ensure_cli_alias(&home);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn compute_binary_hash_returns_12_lowercase_hex_chars() {
        let h = compute_binary_hash();
        assert_eq!(h.len(), 12);
        assert!(h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }
}
