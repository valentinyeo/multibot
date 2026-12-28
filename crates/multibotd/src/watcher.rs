use crate::process::ProcessManager;
use crate::providers::{
    ArchiveStore, DEFAULT_HISTORY_MAX_BYTES, DeltaRead, DiscoveryContext, LiveActivity,
    MetadataStore, claude::is_subagent_transcript_path, compute_semantic_working, now_ms,
    read_history_delta, summarize_session_by_agent, system_time_ms,
};
use anyhow::{Result, anyhow};
use multibot_proto::{AgentKind, ServerEvent};
use notify::event::{AccessKind, AccessMode, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tokio::sync::mpsc;
use walkdir::WalkDir;

mod updates;
use updates::*;

pub const COALESCE_WINDOW: Duration = Duration::from_millis(5);
/// Sidebar previews and working dots only. The open chat streams through its own session watcher.
pub const DIR_COALESCE_WINDOW: Duration = Duration::from_millis(150);
const MAX_DELTA_CHUNKS_PER_WAKEUP: usize = 64;

pub type DiskJob = Box<dyn FnOnce() + Send + 'static>;

/// Starts a thread that runs disk jobs in order until every sender is dropped.
pub fn spawn_disk_lane(
    thread: std::thread::Builder,
) -> std::io::Result<(
    std::sync::mpsc::Sender<DiskJob>,
    std::thread::JoinHandle<()>,
)> {
    let (tx, rx) = std::sync::mpsc::channel::<DiskJob>();
    let handle = thread.spawn(move || {
        while let Ok(job) = rx.recv() {
            job();
        }
    })?;
    Ok((tx, handle))
}

struct ActiveSessionWatch {
    stop_tx: mpsc::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

enum DirEvent {
    FsPath(PathBuf),
    /// A new directory appeared under a watched root (or on the path to one).
    CreatedDir(PathBuf),
    /// A record under `~/.claude/sessions` was written or removed, so the live list changed.
    LiveClaudeSession(PathBuf),
    Rescan,
}

/// Directory names inside provider roots that never hold top-level transcripts and can
/// contain thousands of entries (for example Antigravity step outputs and Claude tool results).
const IGNORED_WATCH_DIRS: &[&str] = &[
    "subagents",
    "tool-results",
    "steps",
    "chunks",
    "media",
    "scratch",
];

fn is_ignored_watch_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if IGNORED_WATCH_DIRS.contains(&name) {
        return true;
    }
    path.parent()
        .and_then(|parent| parent.file_name())
        .and_then(|parent| parent.to_str())
        .is_some_and(|parent| parent == ".system_generated")
        && name != "logs"
}

fn keep_watch_dir_entry(entry: &walkdir::DirEntry) -> bool {
    entry.depth() == 0
        || !entry.file_type().is_dir()
        || !is_ignored_watch_dir(entry.path())
}

struct ActiveDirWatch {
    rescan_tx: mpsc::UnboundedSender<DirEvent>,
    stop_tx: mpsc::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

pub struct WatchManager {
    home: PathBuf,
    out_tx: mpsc::UnboundedSender<ServerEvent>,
    process_mgr: Arc<ProcessManager>,
    disk_tx: Option<std::sync::mpsc::Sender<DiskJob>>,
    interactive_tx: Option<std::sync::mpsc::Sender<DiskJob>>,
    sessions: HashMap<String, ActiveSessionWatch>,
    dir_watch: Option<ActiveDirWatch>,
    shell_task: Option<tokio::task::JoinHandle<()>>,
}

async fn run_on_disk<T, F>(disk_tx: Option<&std::sync::mpsc::Sender<DiskJob>>, f: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    match disk_tx {
        Some(tx) => {
            let (res_tx, res_rx) = tokio::sync::oneshot::channel();
            let job: DiskJob = Box::new(move || {
                let _ = res_tx.send(f());
            });
            if tx.send(job).is_err() {
                return None;
            }
            res_rx.await.ok()
        }
        None => Some(f()),
    }
}

impl WatchManager {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(
        home: PathBuf,
        out_tx: mpsc::UnboundedSender<ServerEvent>,
        process_mgr: Arc<ProcessManager>,
    ) -> Self {
        Self {
            home,
            out_tx,
            process_mgr,
            disk_tx: None,
            interactive_tx: None,
            sessions: HashMap::new(),
            dir_watch: None,
            shell_task: None,
        }
    }

    /// `interactive_tx` serves the watched chats; everything the sidebar needs goes to `disk_tx`.
    pub fn with_disk_lanes(
        home: PathBuf,
        out_tx: mpsc::UnboundedSender<ServerEvent>,
        process_mgr: Arc<ProcessManager>,
        disk_tx: std::sync::mpsc::Sender<DiskJob>,
        interactive_tx: std::sync::mpsc::Sender<DiskJob>,
    ) -> Self {
        Self {
            home,
            out_tx,
            process_mgr,
            disk_tx: Some(disk_tx),
            interactive_tx: Some(interactive_tx),
            sessions: HashMap::new(),
            dir_watch: None,
            shell_task: None,
        }
    }

    pub fn is_watching(&self, session_id: &str) -> bool {
        self.sessions.contains_key(session_id)
    }

    pub async fn watch_session(
        &mut self,
        reply: mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
        source_path: PathBuf,
        agent: AgentKind,
        skip_initial_history: bool,
    ) -> Result<()> {
        if agent == AgentKind::Shell {
            let _ = reply.send(crate::providers::tmux::empty_history(session_id));
            return Ok(());
        }

        // Idempotent re-watch for the same session_id without affecting other sessions.
        if let Some(prev) = self.sessions.remove(&session_id) {
            let _ = prev.stop_tx.try_send(());
        }

        let requested_path = source_path;
        let source_path = if agent == AgentKind::Antigravity {
            crate::providers::antigravity::resolve_transcript(
                &self.home,
                &session_id,
                &requested_path,
            )
        } else {
            requested_path.clone()
        };
        let targets = session_watch_targets(&self.home, &session_id, &requested_path, agent);
        let watched_targets = Arc::new(std::sync::Mutex::new(targets.clone()));
        let callback_targets = Arc::clone(&watched_targets);
        let (fs_tx, mut fs_rx) = mpsc::unbounded_channel::<()>();
        let fs_tx_requeue = fs_tx.clone();
        let (stop_tx, mut stop_rx) = mpsc::channel::<()>(1);
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                return;
            };
            if is_ignored_read_event(&event.kind) {
                return;
            }
            let matches_name = event.paths.iter().any(|p| {
                let event_path = updates::normalize_watch_path(p);
                callback_targets
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|target| target.starts_with(&event_path))
            }) || (matches!(event.kind, EventKind::Modify(ModifyKind::Name(_)))
                && event.paths.is_empty());
            if matches_name {
                let _ = fs_tx.send(());
            }
        })?;
        let mut watch_dirs = HashSet::new();
        sync_session_watches(&mut watcher, &targets, &mut watch_dirs)?;

        let history_home = self.home.clone();
        let path_for_read = source_path.clone();
        let read_id = session_id.clone();
        let page = run_on_disk(self.interactive_tx.as_ref(), move || {
            crate::continuity::read_page(
                &history_home,
                &read_id,
                agent,
                &path_for_read,
                None,
                Some(DEFAULT_HISTORY_MAX_BYTES),
                Some(200),
                None,
            )
        })
        .await
        .ok_or_else(|| anyhow!("disk worker closed"))??;
        let initial_offset = page
            .latest_offset
            .saturating_sub(crate::continuity::base(&self.home, &session_id));
        let initial_probe = page.probe_sha256.clone();
        let initial_awaiting_rewrite = page.pending_stop_hook_block;
        // The read stays in place so `consumed_offset` and `last_probe` are exact either way;
        // only the duplicate snapshot frame is dropped when the client already asked for it.
        if !skip_initial_history {
            let _ = reply.send(ServerEvent::History {
                session_id: session_id.clone(),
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

        let home = self.home.clone();
        let out_tx = self.out_tx.clone();
        let process_mgr = Arc::clone(&self.process_mgr);
        let disk_tx = self.disk_tx.clone();
        let interactive_tx = self.interactive_tx.clone();
        let sid_task = session_id.clone();

        let task = tokio::spawn(async move {
            let mut watcher = watcher;
            let mut source_path = source_path;
            let mut consumed_offset = initial_offset;
            let mut last_probe = initial_probe;
            let mut awaiting_stop_hook_rewrite = initial_awaiting_rewrite;
            let mut summary_queued = Arc::new(AtomicBool::new(false));

            loop {
                tokio::select! {
                    _ = stop_rx.recv() => break,
                    maybe = fs_rx.recv() => {
                        if maybe.is_none() {
                            break;
                        }
                        while fs_rx.try_recv().is_ok() {}
                        let coalescer = tokio::time::sleep(COALESCE_WINDOW);
                        tokio::pin!(coalescer);
                        loop {
                            tokio::select! {
                                _ = stop_rx.recv() => return,
                                _ = &mut coalescer => break,
                                more = fs_rx.recv() => {
                                    if more.is_none() {
                                        return;
                                    }
                                }
                            }
                        }
                        while fs_rx.try_recv().is_ok() {}

                        let targets = session_watch_targets(&home, &sid_task, &requested_path, agent);
                        *watched_targets.lock().unwrap() = targets.clone();
                        if let Err(err) = sync_session_watches(&mut watcher, &targets, &mut watch_dirs) {
                            let _ = out_tx.send(ServerEvent::Error { code: "watch_failed".into(), message: err.to_string() });
                            return;
                        }
                        let next_source = if agent == AgentKind::Antigravity {
                            crate::providers::antigravity::resolve_transcript(&home, &sid_task, &requested_path)
                        } else { requested_path.clone() };
                        if next_source != source_path {
                            source_path = next_source;
                            // Offsets from the mirror have no meaning in the native file.
                            consumed_offset = u64::MAX;
                            last_probe.clear();
                            awaiting_stop_hook_rewrite = false;
                            // A summary already queued describes the old file.
                            summary_queued = Arc::default();
                        }

                        let home_c = home.clone();
                        let sid_c = sid_task.clone();
                        let path_c = source_path.clone();
                        let pm_c = Arc::clone(&process_mgr);
                        let out_c = out_tx.clone();
                        let mut off = consumed_offset;
                        let mut probe = last_probe.clone();
                        let mut awaiting = awaiting_stop_hook_rewrite;

                        let Some((new_off, new_probe, new_awaiting, update)) =
                            run_on_disk(interactive_tx.as_ref(), move || {
                                let update = process_file_update(
                                    &home_c,
                                    &sid_c,
                                    &path_c,
                                    agent,
                                    &mut off,
                                    &mut probe,
                                    &mut awaiting,
                                    &pm_c,
                                    &out_c,
                                );
                                (off, probe, awaiting, update)
                            })
                            .await
                        else {
                            break;
                        };
                        consumed_offset = new_off;
                        last_probe = new_probe;
                        awaiting_stop_hook_rewrite = new_awaiting;
                        if update.changed {
                            queue_session_updated(
                                disk_tx.as_ref(),
                                &summary_queued,
                                &home,
                                &source_path,
                                agent,
                                &process_mgr,
                                &out_tx,
                            );
                        }
                        if update.needs_more {
                            let _ = fs_tx_requeue.send(());
                        }
                    }
                }
            }
        });

        self.sessions
            .insert(session_id, ActiveSessionWatch { stop_tx, task });
        Ok(())
    }

    pub fn unwatch_session(&mut self, session_id: Option<&str>) {
        match session_id {
            None => {
                for (_, w) in self.sessions.drain() {
                    let _ = w.stop_tx.try_send(());
                }
            }
            Some(id) => {
                if let Some(w) = self.sessions.remove(id) {
                    let _ = w.stop_tx.try_send(());
                }
            }
        }
    }

    pub fn watch_directory(&mut self) {
        if self.shell_task.is_none()
            && let Some(disk_tx) = self.disk_tx.clone()
        {
            self.shell_task = Some(crate::shell_watch::start(
                self.home.clone(),
                self.out_tx.clone(),
                Arc::clone(&self.process_mgr),
                disk_tx,
            ));
        }

        if let Some(ref w) = self.dir_watch {
            let _ = w.rescan_tx.send(DirEvent::Rescan);
            return;
        }
        let desired_roots = desired_provider_watch_roots(&self.home);
        // Claude Code publishes one record per running process here. It is watched
        // non-recursively and is not a transcript root: a record tells us a chat started,
        // stopped or was renamed, not that a transcript file changed.
        let live_claude_dir = claude_sessions_dir(&self.home);
        if desired_roots.is_empty()
            && !live_claude_dir.is_dir()
            && nearest_existing_ancestor(&live_claude_dir).is_none()
        {
            return;
        }

        let (dir_tx, mut dir_rx) = mpsc::unbounded_channel::<DirEvent>();
        let rescan_tx = dir_tx.clone();
        let (stop_tx, mut stop_rx) = mpsc::channel::<()>(1);

        let callback_roots: Vec<PathBuf> = desired_roots.iter().map(|(r, _)| r.clone()).collect();
        let callback_live_dir = live_claude_dir.clone();
        let Ok(mut watcher) = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                return;
            };
            if is_ignored_read_event(&event.kind) {
                return;
            }
            let is_create = matches!(&event.kind, EventKind::Create(_));
            for p in event.paths {
                if p.starts_with(&callback_live_dir) {
                    let _ = dir_tx.send(DirEvent::LiveClaudeSession(p));
                    continue;
                }
                let is_jsonl = p.extension().and_then(|e| e.to_str()) == Some("jsonl");
                if is_jsonl {
                    let _ = dir_tx.send(DirEvent::FsPath(p));
                } else if is_create
                    && p.is_dir()
                    && callback_roots
                        .iter()
                        .any(|r| p.starts_with(r) || r.starts_with(&p))
                {
                    let _ = dir_tx.send(DirEvent::CreatedDir(p));
                } else if callback_roots.iter().any(|r| r.starts_with(&p)) {
                    // An ancestor of a desired root changed before the root could be watched.
                    let _ = dir_tx.send(DirEvent::FsPath(p));
                }
            }
        }) else {
            return;
        };

        let mut watched_roots: Vec<(PathBuf, AgentKind)> = Vec::new();
        let mut watched_root_set: HashSet<PathBuf> = HashSet::new();
        let mut watched_ancestors: HashSet<PathBuf> = HashSet::new();
        let mut watched_live_claude: Option<(PathBuf, bool)> = None;

        // Synchronously attach watches for existing roots + nearest existing ancestors
        // of not-yet-created roots BEFORE returning, so immediate post-call creates are caught.
        let _ = sync_dir_watches(
            &mut watcher,
            &desired_roots,
            &mut watched_roots,
            &mut watched_root_set,
            &mut watched_ancestors,
            false,
        );
        sync_claude_sessions_watch(&mut watcher, &live_claude_dir, &mut watched_live_claude);

        let home = self.home.clone();
        let out_tx = self.out_tx.clone();
        let process_mgr = Arc::clone(&self.process_mgr);
        let disk_tx = self.disk_tx.clone();

        let task = tokio::spawn(async move {
            let mut watcher = watcher;
            // Records that vanished no longer carry a session id, so the transcript each one
            // pointed at is remembered to emit the stop once.
            let mut live_claude_transcripts: HashMap<PathBuf, PathBuf> = HashMap::new();
            loop {
                tokio::select! {
                    _ = stop_rx.recv() => break,
                    maybe = dir_rx.recv() => {
                        let Some(first_ev) = maybe else {
                            break;
                        };
                        let mut batch = vec![first_ev];

                        let coalescer = tokio::time::sleep(DIR_COALESCE_WINDOW);
                        tokio::pin!(coalescer);
                        loop {
                            tokio::select! {
                                _ = stop_rx.recv() => return,
                                _ = &mut coalescer => break,
                                more = dir_rx.recv() => {
                                    match more {
                                        Some(ev) => batch.push(ev),
                                        None => return,
                                    }
                                }
                            }
                        }
                        while let Ok(ev) = dir_rx.try_recv() {
                            batch.push(ev);
                        }

                        let mut dirty_jsonl = HashSet::new();
                        let mut dirty_dirs = HashSet::new();
                        let mut dirty_live_claude = HashSet::new();
                        let mut should_sync = false;

                        for ev in batch {
                            match ev {
                                DirEvent::Rescan => {
                                    should_sync = true;
                                }
                                DirEvent::LiveClaudeSession(p) => {
                                    dirty_live_claude.insert(p);
                                }
                                DirEvent::FsPath(p) => {
                                    if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                                        dirty_jsonl.insert(p);
                                    } else if watched_root_set.len() < desired_roots.len()
                                        && desired_roots.iter().any(|(root, _)| root.starts_with(&p))
                                    {
                                        should_sync = true;
                                    }
                                }
                                DirEvent::CreatedDir(p) => {
                                    if !is_ignored_watch_dir(&p) {
                                        should_sync = true;
                                        dirty_dirs.insert(p);
                                    }
                                }
                            }
                        }

                        if should_sync {
                            let discovered = sync_dir_watches(
                                &mut watcher,
                                &desired_roots,
                                &mut watched_roots,
                                &mut watched_root_set,
                                &mut watched_ancestors,
                                true,
                            );
                            dirty_jsonl.extend(discovered);
                            sync_claude_sessions_watch(
                                &mut watcher,
                                &live_claude_dir,
                                &mut watched_live_claude,
                            );
                        }

                        if !dirty_live_claude.is_empty() {
                            // Cheap retry: a deleted sessions directory takes its watch with it,
                            // and deleting a record is exactly when that happens.
                            sync_claude_sessions_watch(
                                &mut watcher,
                                &live_claude_dir,
                                &mut watched_live_claude,
                            );
                        }

                        for dir_path in dirty_dirs {
                            if let Some(agent) = classify_agent_for_path(&dir_path, &watched_roots) {
                                for entry in WalkDir::new(&dir_path)
                                    .max_depth(4)
                                    .into_iter()
                                    .filter_entry(keep_watch_dir_entry)
                                    .flatten()
                                {
                                    let ep = entry.path();
                                    if ep.is_file()
                                        && ep.extension().and_then(|e| e.to_str()) == Some("jsonl")
                                        && (agent != AgentKind::Claude || !is_subagent_transcript_path(ep))
                                    {
                                        dirty_jsonl.insert(ep.to_path_buf());
                                    }
                                }
                            }
                        }

                        let stopped_claude: HashSet<PathBuf> = dirty_live_claude.iter()
                            .filter(|path| !path.exists())
                            .filter_map(|path| live_claude_transcripts.get(path).cloned())
                            .collect();
                        let live_targets = changed_live_claude_transcripts(
                            &home,
                            &dirty_live_claude,
                            &mut live_claude_transcripts,
                        );

                        if dirty_jsonl.is_empty() && live_targets.is_empty() {
                            continue;
                        }

                        let mut targets: Vec<(PathBuf, AgentKind)> = Vec::new();
                        for path in dirty_jsonl {
                            if !path.is_file() {
                                continue;
                            }
                            if let Some(agent) = classify_agent_for_path(&path, &watched_roots) {
                                if agent == AgentKind::Claude && is_subagent_transcript_path(&path) {
                                    continue;
                                }
                                targets.push((path, agent));
                            }
                        }
                        let live_set: HashSet<PathBuf> = live_targets.into_iter().collect();
                        for path in &live_set {
                            if path.is_file() && !targets.iter().any(|(target, _)| target == path) {
                                targets.push((path.clone(), AgentKind::Claude));
                            }
                        }
                        if targets.is_empty() {
                            continue;
                        }

                        let home_c = home.clone();
                        let pm_c = Arc::clone(&process_mgr);
                        let out_c = out_tx.clone();
                        if run_on_disk(disk_tx.as_ref(), move || {
                            let metadata = MetadataStore::load(&home_c);
                            let archive = ArchiveStore::load(&home_c);
                            let live = LiveActivity::cached(&home_c);
                            let active_ids = pm_c.active_session_ids();
                            let connected_ids = pm_c.connected_session_ids();
                            let server_workspaces =
                                crate::server_workspaces::ServerWorkspaceIndex::load_default_cached();
                            let ctx = DiscoveryContext {
                                active_session_ids: &active_ids,
                                active_session_pids: &pm_c.active_session_pids(),
                                connected_session_ids: &connected_ids,
                                metadata: &metadata,
                                archive: &archive,
                                live: &live,
                                include_archived: true,
                                server_workspaces: &server_workspaces,
                            };
                            let mut summaries = Vec::new();
                            for (path, agent) in targets {
                                if !path.is_file() {
                                    continue;
                                }
                                let mtime_ms = path
                                    .metadata()
                                    .ok()
                                    .and_then(|m| m.modified().ok())
                                    .map(system_time_ms)
                                    .unwrap_or_else(now_ms);
                                // Live-record changes include one last update after exit, when
                                // the chat is no longer held open by its process.
                                let live_claude_update = agent == AgentKind::Claude && live_set.contains(&path);
                                if matches!(agent, AgentKind::Claude | AgentKind::Codex | AgentKind::Pi | AgentKind::Cursor)
                                    && !live_claude_update
                                    && !ctx.is_held_open_path(&path, &HashSet::new()) {
                                    continue;
                                }
                                let mut summary =
                                    summarize_session_by_agent(agent, &path, mtime_ms, &ctx);
                                if stopped_claude.contains(&path) && !active_ids.contains(&summary.id) {
                                    summary.working = false;
                                }
                                if live_set.contains(&path) && summary.archived {
                                    continue;
                                }
                                if (matches!(agent, AgentKind::Claude | AgentKind::Antigravity | AgentKind::Codex)
                                    && !live_claude_update && !ctx.is_shown(&summary))
                                    || (matches!(agent, AgentKind::Pi | AgentKind::Cursor)
                                        && summary.archived && summary.archive_kill_process) {
                                    continue;
                                }
                                summaries.push(summary);
                            }
                            crate::subworkers::populate(&home_c, &mut summaries, &metadata, ctx.active_session_pids);
                            crate::providers::repo_favicon::populate(&home_c, &mut summaries);
                            for session in summaries {
                                pm_c.send_session_updated(&out_c, session);
                            }
                        })
                        .await
                        .is_none()
                        {
                            break;
                        }
                    }
                }
            }
        });

        self.dir_watch = Some(ActiveDirWatch {
            rescan_tx,
            stop_tx,
            task,
        });
    }

    pub fn unwatch_directory(&mut self) {
        if let Some(task) = self.shell_task.take() {
            task.abort();
        }
        if let Some(w) = self.dir_watch.take() {
            let _ = w.stop_tx.try_send(());
        }
    }

    /// Stops all active session and directory watchers and awaits their tasks so every
    /// task drops its lane and `out_tx` clones cleanly before shutdown.
    pub async fn shutdown(&mut self) {
        if let Some(task) = self.shell_task.take() {
            task.abort();
            let _ = task.await;
        }
        let handles: Vec<tokio::task::JoinHandle<()>> = self
            .sessions
            .drain()
            .map(|(_, w)| {
                let _ = w.stop_tx.try_send(());
                w.task
            })
            .collect();
        let dir_handle = self.dir_watch.take().map(|w| {
            let _ = w.stop_tx.try_send(());
            w.task
        });
        for h in handles {
            let _ = h.await;
        }
        if let Some(h) = dir_handle {
            let _ = h.await;
        }
    }
}

#[cfg(test)]
#[path = "watcher_tests.rs"]
mod tests;
