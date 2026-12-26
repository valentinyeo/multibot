//! Tmux lifecycle events plus a low-frequency process check for quiet background workers.
use crate::process::ProcessManager;
use crate::providers::{
    ArchiveStore, DiscoveryContext, LiveActivity, MetadataStore,
    discover_lifecycle_sessions_with_ctx,
};
use crate::watcher::DiskJob;
use multibot_proto::{AgentKind, LocalWindowsShell, ServerEvent, SessionSummary};
use notify::{RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

fn is_live_socket(path: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(path).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

fn has_tmux_socket(dir: &Path) -> bool {
    if let Ok(tmux) = std::env::var("TMUX")
        && let Some(socket) = tmux.split(',').next().filter(|s| !s.is_empty())
    {
        return is_live_socket(Path::new(socket));
    }
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().any(|entry| is_live_socket(&entry.path())))
        .unwrap_or(false)
}

/// Whether a live shell runs in tmux. Local Windows shells have no control client to attach, so
/// counting them would retry the attach, and rescan every session, forever.
fn has_live_tmux_shell(sessions: &[SessionSummary]) -> bool {
    sessions.iter().any(|session| {
        session.agent == AgentKind::Shell
            && !session.archived
            && LocalWindowsShell::from_source_path(&session.source_path).is_none()
    })
}

/// What one telemetry pass changed across live sessions.
#[derive(Debug, Default, PartialEq, Eq)]
struct TelemetryChanges {
    /// Indices of sessions whose subworkers, board pulse or proactive schedule changed.
    changed: Vec<usize>,
    subworkers_changed: bool,
    had_workers_exited: bool,
}

fn refresh_live_telemetry(
    home: &Path,
    process: &ProcessManager,
    sessions: &mut [SessionSummary],
) -> TelemetryChanges {
    let live_indices: Vec<usize> = sessions
        .iter()
        .enumerate()
        .filter(|(_, session)| !session.archived)
        .map(|(index, _)| index)
        .collect();
    let mut live: Vec<SessionSummary> = live_indices
        .iter()
        .map(|&index| sessions[index].clone())
        .collect();
    let metadata = MetadataStore::load(home);
    crate::subworkers::populate(
        home,
        &mut live,
        &metadata,
        &process.active_session_pids(),
    );
    crate::board_pulse::populate(home, &mut live, &metadata);
    crate::proactive::populate(home, &mut live);
    let mut changes = TelemetryChanges::default();
    for (index, updated) in live_indices.into_iter().zip(live) {
        let session = &mut sessions[index];
        let subworkers_changed = session.subworkers != updated.subworkers;
        let board_pulse_changed = session.board_pulse != updated.board_pulse;
        let proactive_changed = session.proactive != updated.proactive;
        if subworkers_changed {
            changes.subworkers_changed = true;
            if !session.subworkers.is_empty() && updated.subworkers.is_empty() {
                changes.had_workers_exited = true;
            }
        }
        if subworkers_changed || board_pulse_changed || proactive_changed {
            changes.changed.push(index);
        }
        session.subworkers = updated.subworkers;
        session.board_pulse = updated.board_pulse;
        session.proactive = updated.proactive;
    }
    changes
}

/// Pushes only the sessions whose telemetry changed; returns true when a worker exited so
/// the caller rediscovers and working state can drop back to idle.
fn apply_telemetry_update(
    out: &mpsc::UnboundedSender<ServerEvent>,
    process: &ProcessManager,
    previous: &mut Vec<SessionSummary>,
    updated: Vec<SessionSummary>,
    changes: &TelemetryChanges,
) -> bool {
    if changes.changed.is_empty() {
        return false;
    }
    *previous = updated;
    for &index in &changes.changed {
        if let Some(session) = previous.get(index) {
            process.send_session_telemetry(out, session.clone());
        }
    }
    changes.subworkers_changed && changes.had_workers_exited
}

/// Telemetry cadence: fast while any live session has subworkers, slower when idle.
fn worker_tick_period(sessions: &[SessionSummary]) -> std::time::Duration {
    let busy = sessions
        .iter()
        .any(|session| !session.archived && !session.subworkers.is_empty());
    std::time::Duration::from_secs(if busy { 3 } else { 6 })
}

fn socket_dir() -> PathBuf {
    if let Ok(tmux) = std::env::var("TMUX")
        && let Some(socket) = tmux.split(',').next()
        && let Some(parent) = std::path::Path::new(socket).parent()
    {
        return parent.to_path_buf();
    }
    #[cfg(unix)]
    let uid = {
        unsafe extern "C" {
            fn getuid() -> u32;
        }
        unsafe { getuid() }
    };
    #[cfg(not(unix))]
    let uid = 0;
    let base = std::env::var_os("TMUX_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join(format!("tmux-{uid}"))
}

pub fn start(
    home: PathBuf,
    out: mpsc::UnboundedSender<ServerEvent>,
    process: Arc<ProcessManager>,
    disk: std::sync::mpsc::Sender<DiskJob>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let dir = socket_dir();
        let (wake, mut wakes) = mpsc::unbounded_channel();
        let watch_dir = dir.clone();
        let lease_dir = home.join(".local/state/fleet/leases");
        let watch_leases = lease_dir.clone();
        let lease_watch_parent = lease_dir
            .ancestors()
            .skip(1)
            .find(|p| p.is_dir())
            .map(Path::to_path_buf);
        let lease_watch_parent_filter = lease_watch_parent.clone();
        let Ok(mut watcher) =
            notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
                if let Ok(ev) = ev
                    && !matches!(ev.kind, notify::EventKind::Access(_))
                    && ev.paths.iter().any(|p| {
                        let is_remove = matches!(ev.kind, notify::EventKind::Remove(_));
                        (!is_remove
                            && (p == &watch_dir || p.parent() == Some(watch_dir.as_path())))
                            || p.starts_with(&watch_leases)
                            || (matches!(ev.kind, notify::EventKind::Create(_))
                                && watch_leases.starts_with(p)
                                && Some(p.as_path()) != lease_watch_parent_filter.as_deref())
                    })
                {
                    let _ = wake.send(());
                }
            })
        else {
            return;
        };
        if let Some(parent) = dir.parent() {
            let _ = watcher.watch(parent, RecursiveMode::NonRecursive);
        }
        if let Some(parent) = lease_watch_parent {
            let _ = watcher.watch(&parent, RecursiveMode::NonRecursive);
        }
        let mut watched_leases = false;
        let mut watched_dir = false;
        let mut previous = Vec::new();
        let mut attach_retries = 0;
        let mut worker_tick = tokio::time::interval(std::time::Duration::from_secs(3));
        worker_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            // No output subscription, terminal size influence, or mutations to legacy hooks.
            let mut child = if has_tmux_socket(&dir) {
                let mut command = tokio::process::Command::new("tmux");
                if let Ok(tmux) = std::env::var("TMUX")
                    && let Some(socket) = tmux.split(',').next().filter(|s| !s.is_empty())
                {
                    command.args(["-S", socket]);
                }
                command
                    .env_remove("TMUX")
                    .args(["-C", "attach-session", "-f", "no-output,ignore-size"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .ok()
            } else {
                None
            };
            let mut lines = child
                .as_mut()
                .and_then(|c| c.stdout.take())
                .map(|out| BufReader::new(out).lines());
            let mut refresh = true;
            loop {
                if !watched_dir && dir.is_dir() {
                    watched_dir = watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok();
                }
                if !watched_leases && lease_dir.is_dir() {
                    watched_leases = watcher
                        .watch(&lease_dir, RecursiveMode::NonRecursive)
                        .is_ok();
                }
                if refresh {
                    let home = home.clone();
                    let out = out.clone();
                    let process = Arc::clone(&process);
                    let old = previous.clone();
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if disk
                        .send(Box::new(move || {
                            let metadata = MetadataStore::load(&home);
                            let archive = ArchiveStore::load(&home);
                            let live = LiveActivity::cached(&home);
                            let active = process.active_session_ids();
                            let connected = process.connected_session_ids();
                            let index =
                                crate::server_workspaces::ServerWorkspaceIndex::load_default_cached(
                                );
                            let ctx = DiscoveryContext {
                                active_session_ids: &active,
                                active_session_pids: &process.active_session_pids(),
                                connected_session_ids: &connected,
                                metadata: &metadata,
                                archive: &archive,
                                live: &live,
                                include_archived: true,
                                server_workspaces: &index,
                            };
                            let sessions = discover_lifecycle_sessions_with_ctx(&home, 500, &ctx);
                            if sessions != old {
                                process.send_sessions_with_permissions(&out, sessions.clone());
                            }
                            let _ = tx.send(sessions);
                        }))
                        .is_err()
                    {
                        return;
                    }
                    let Ok(sessions) = rx.await else { return };
                    previous = sessions;
                    // Live shells need a control client even after the startup grace.
                    // Empty servers return to event-only waiting after bounded retries.
                    if lines.is_none()
                        && (has_live_tmux_shell(&previous)
                            || (has_tmux_socket(&dir) && attach_retries < 5))
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(25 << attach_retries))
                            .await;
                        attach_retries = (attach_retries + 1).min(5);
                        break;
                    }
                }
                tokio::select! {
                    _ = worker_tick.tick(), if !previous.is_empty() => {
                        let home = home.clone();
                        let out = out.clone();
                        let old = previous.clone();
                        let process_for_disk = Arc::clone(&process);
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if disk.send(Box::new(move || {
                            let mut updated = old;
                            let changes =
                                refresh_live_telemetry(&home, &process_for_disk, &mut updated);
                            let _ = tx.send((updated, changes));
                        })).is_err() {
                            return;
                        }
                        let Ok((updated, changes)) = rx.await else {
                            return;
                        };
                        // Push telemetry immediately; rediscover only when the last worker exits
                        // so working state can drop back to idle without a disk rescan on appearance.
                        refresh = apply_telemetry_update(
                            &out,
                            &process,
                            &mut previous,
                            updated,
                            &changes,
                        );
                        worker_tick.reset_after(worker_tick_period(&previous));
                    }
                    wake = wakes.recv() => {
                        if wake.is_none() { return; }
                        while wakes.try_recv().is_ok() {}
                        attach_retries = 0;
                        if lines.is_none() { break; }
                        refresh = true;
                    }
                    line = async { lines.as_mut().unwrap().next_line().await }, if lines.is_some() => {
                        match line {
                            Ok(Some(line)) => {
                                if line.starts_with("%session-changed ") { attach_retries = 0; }
                                refresh = line.starts_with("%session-changed ") || line.starts_with("%sessions-changed") || line.starts_with("%session-renamed")
                                    || line.starts_with("%window-renamed ") || line.starts_with("%unlinked-window-renamed ")
                                    || line.starts_with("%window-pane-changed") || line.starts_with("%session-window-changed");
                            }
                            _ => {
                                lines = None;
                                drop(child.take());
                                while wakes.try_recv().is_ok() {}
                                refresh = true;
                            }
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ArchivedEntry, SessionMetaEntry};

    #[tokio::test]
    async fn shell_watch_preserves_dissolved_sessions_alongside_live_sessions() {
        let home = std::env::temp_dir().join(format!(
            "shell-watch-{}-{}",
            std::process::id(),
            crate::providers::now_ms()
        ));
        let mut metadata = MetadataStore::default();
        let mut archive = ArchiveStore::default();
        for sid in ["watch-live", "watch-dissolved"] {
            let path = crate::providers::antigravity::hosted_history_path(&home, sid);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("{{\"type\":\"multibot_meta\",\"session_id\":\"{sid}\",\"agent\":\"antigravity\",\"title\":\"{sid}\"}}\n")).unwrap();
            metadata.sessions.insert(
                sid.into(),
                SessionMetaEntry {
                    agent: Some(AgentKind::Antigravity),
                    source_path: Some(path.to_string_lossy().into()),
                    ..Default::default()
                },
            );
            if sid == "watch-dissolved" {
                archive.archived.insert(
                    sid.into(),
                    ArchivedEntry {
                        archived_at_ms: 1,
                        kill_process: true,
                        agent: Some(AgentKind::Antigravity),
                        source_path: Some(path.to_string_lossy().into()),
                    },
                );
            }
        }
        archive.archived.insert(
            "watch-killed-shell".into(),
            ArchivedEntry {
                archived_at_ms: 1,
                kill_process: true,
                agent: Some(AgentKind::Shell),
                source_path: Some("tmux:watch-killed-shell".into()),
            },
        );
        metadata.save(&home).unwrap();
        archive.save(&home).unwrap();
        let (out, mut events) = mpsc::unbounded_channel();
        let process = ProcessManager::new(home.clone(), out.clone());
        let (disk, jobs) = std::sync::mpsc::channel::<DiskJob>();
        let worker = std::thread::spawn(move || {
            while let Ok(job) = jobs.recv() {
                job();
            }
        });
        let watch = start(home.clone(), out, process, disk);
        let event = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        watch.abort();
        let _ = watch.await;
        worker.join().unwrap();
        let ServerEvent::Sessions { sessions } = event else {
            panic!("expected sessions")
        };
        assert!(sessions.iter().any(|s| s.id == "watch-live" && !s.archived));
        for sid in ["watch-dissolved", "watch-killed-shell"] {
            let session = sessions
                .iter()
                .find(|s| s.id == sid)
                .expect("watch must retain dissolved sessions");
            assert!(session.archived && session.archive_kill_process);
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn has_tmux_socket_requires_existing_entry() {
        let dir = std::env::temp_dir().join(format!(
            "sw-sock-{}-{}",
            std::process::id(),
            crate::providers::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!has_tmux_socket(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!has_tmux_socket(&dir));
        let sock = dir.join("default");
        std::fs::write(dir.join("plain"), b"").unwrap();
        assert!(!has_tmux_socket(&dir));
        std::os::unix::net::UnixListener::bind(&sock).unwrap();
        assert!(!has_tmux_socket(&dir));
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        assert!(has_tmux_socket(&dir));
        drop(listener);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn worker_tick_ignores_archived_board_pulse_and_avoids_rediscovery_on_pulse_only_change() {
        let home = std::env::temp_dir().join(format!(
            "shell-watch-pulse-{}-{}",
            std::process::id(),
            crate::providers::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let pulse_dir = home.join(".local/state/board-pulse");
        std::fs::create_dir_all(&pulse_dir).unwrap();
        let (out, _events) = mpsc::unbounded_channel();
        let process = ProcessManager::new(home.clone(), out);
        std::fs::write(
            pulse_dir.join("session-archived-1.json"),
            r#"{"board":"board-1","updated_at":1,"open":1}"#,
        )
        .unwrap();
        let mut sessions = vec![SessionSummary {
            id: "archived-1".into(),
            agent: AgentKind::Claude,
            archived: true,
            ..Default::default()
        }];
        assert_eq!(
            refresh_live_telemetry(&home, &process, &mut sessions),
            TelemetryChanges::default()
        );
        assert_eq!(sessions[0].board_pulse, None);

        std::fs::write(
            pulse_dir.join("session-live-1.json"),
            r#"{"board":"board-1","updated_at":1,"open":2}"#,
        )
        .unwrap();
        sessions.push(SessionSummary {
            id: "live-1".into(),
            agent: AgentKind::Claude,
            archived: false,
            ..Default::default()
        });
        assert_eq!(
            refresh_live_telemetry(&home, &process, &mut sessions),
            TelemetryChanges {
                changed: vec![1],
                ..Default::default()
            }
        );
        assert!(sessions[1].board_pulse.is_some());
        assert_eq!(sessions[0].board_pulse, None);
        assert_eq!(
            refresh_live_telemetry(&home, &process, &mut sessions),
            TelemetryChanges::default()
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    fn worker(pid: u32) -> multibot_proto::SubworkerInfo {
        multibot_proto::SubworkerInfo {
            pid,
            label: "HTPR-10559".into(),
            ..Default::default()
        }
    }

    fn telemetry_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "shell-watch-{tag}-{}-{}",
            std::process::id(),
            crate::providers::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn subworker_appearance_pushes_immediately_and_exit_triggers_rediscovery() {
        let home = telemetry_home("subworkers");
        let (out, mut events) = mpsc::unbounded_channel();
        let process = ProcessManager::new(home.clone(), out.clone());
        let before = vec![SessionSummary {
            id: "live-1".into(),
            agent: AgentKind::Claude,
            ..Default::default()
        }];
        let mut previous = before.clone();
        let mut appeared = before;
        appeared[0].subworkers.push(worker(42));
        let changes = TelemetryChanges {
            changed: vec![0],
            subworkers_changed: true,
            ..Default::default()
        };
        assert!(!apply_telemetry_update(&out, &process, &mut previous, appeared, &changes));
        let ServerEvent::SessionUpdated { session } = events.try_recv().unwrap() else {
            panic!("expected a single-session push");
        };
        assert_eq!(session.id, "live-1");
        assert_eq!(session.subworkers.len(), 1);
        assert_eq!(previous[0].subworkers.len(), 1);
        assert!(events.try_recv().is_err());

        // The cache updated in the same push, so a later transcript summary keeps the badge.
        let (reply, mut replies) = mpsc::unbounded_channel();
        process.send_session_updated(
            &reply,
            SessionSummary {
                id: "live-1".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            },
        );
        assert!(matches!(
            replies.try_recv().unwrap(),
            ServerEvent::SessionUpdated { session } if session.subworkers.len() == 1
        ));

        let mut empty = previous.clone();
        empty[0].subworkers.clear();
        let exited = TelemetryChanges {
            changed: vec![0],
            subworkers_changed: true,
            had_workers_exited: true,
        };
        assert!(apply_telemetry_update(&out, &process, &mut previous, empty, &exited));
        let ServerEvent::SessionUpdated { session } = events.try_recv().unwrap() else {
            panic!("expected immediate empty subworker push");
        };
        assert!(session.subworkers.is_empty());
        assert!(events.try_recv().is_err());

        // The exit cleared the cache too, so no stale badge comes back.
        process.send_session_updated(
            &reply,
            SessionSummary {
                id: "live-1".into(),
                agent: AgentKind::Claude,
                ..Default::default()
            },
        );
        assert!(matches!(
            replies.try_recv().unwrap(),
            ServerEvent::SessionUpdated { session } if session.subworkers.is_empty()
        ));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn telemetry_change_pushes_only_the_changed_session() {
        let home = telemetry_home("targeted");
        let (out, mut events) = mpsc::unbounded_channel();
        let process = ProcessManager::new(home.clone(), out.clone());
        let before: Vec<SessionSummary> = ["live-a", "live-b", "live-c"]
            .into_iter()
            .map(|id| SessionSummary {
                id: id.into(),
                agent: AgentKind::Claude,
                ..Default::default()
            })
            .collect();
        let mut previous = before.clone();

        let unchanged = before.clone();
        let none = TelemetryChanges::default();
        assert!(!apply_telemetry_update(&out, &process, &mut previous, unchanged, &none));
        assert!(events.try_recv().is_err(), "no change must emit nothing");

        let mut updated = before;
        updated[1].subworkers.push(worker(7));
        updated[1].board_pulse = Some(multibot_proto::BoardPulse {
            board: "board-1".into(),
            ..Default::default()
        });
        let changes = TelemetryChanges {
            changed: vec![1],
            subworkers_changed: true,
            ..Default::default()
        };
        assert!(!apply_telemetry_update(&out, &process, &mut previous, updated, &changes));
        let ServerEvent::SessionUpdated { session } = events.try_recv().unwrap() else {
            panic!("expected one SessionUpdated, not a full Sessions list");
        };
        assert_eq!(session.id, "live-b");
        assert_eq!(session.subworkers, vec![worker(7)]);
        assert_eq!(
            session.board_pulse.as_ref().map(|p| p.board.as_str()),
            Some("board-1")
        );
        assert!(events.try_recv().is_err(), "unchanged sessions stay quiet");
        assert_eq!(previous[1].subworkers.len(), 1);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn only_live_tmux_shells_keep_the_control_client_retrying() {
        let shell = |source_path: &str, archived| SessionSummary {
            agent: AgentKind::Shell,
            source_path: source_path.into(),
            archived,
            ..Default::default()
        };
        assert!(has_live_tmux_shell(&[shell("tmux:a", false)]));
        assert!(!has_live_tmux_shell(&[
            shell("tmux:a", true),
            shell("win-shell:pwsh:b", false),
            shell("win-shell:cmd:c", false),
        ]));
    }

    #[test]
    fn worker_tick_slows_down_when_no_live_session_has_subworkers() {
        let mut sessions = vec![SessionSummary {
            id: "live-1".into(),
            ..Default::default()
        }];
        assert_eq!(
            worker_tick_period(&sessions),
            std::time::Duration::from_secs(6)
        );
        sessions.push(SessionSummary {
            id: "archived-1".into(),
            archived: true,
            subworkers: vec![worker(1)],
            ..Default::default()
        });
        assert_eq!(
            worker_tick_period(&sessions),
            std::time::Duration::from_secs(6)
        );
        sessions[0].subworkers.push(worker(2));
        assert_eq!(
            worker_tick_period(&sessions),
            std::time::Duration::from_secs(3)
        );
    }
}
