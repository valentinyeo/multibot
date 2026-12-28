use super::*;
use crate::providers::{
    FirstTurnOutcome, activity::is_oneshot_or_worker_claude_process,
    claude::is_subagent_transcript_path,
};
use serde_json::Value;
use std::sync::atomic::Ordering;

/// Upper bound on the live Claude records this daemon remembers across batches.
const MAX_TRACKED_LIVE_CLAUDE_SESSIONS: usize = 500;
/// Cap for one `~/.claude/sessions/<pid>.json` read (the live file is under 1 KiB).
const MAX_CLAUDE_SESSION_RECORD_BYTES: u64 = 256 * 1024;

/// Where Claude Code publishes one record per running process.
pub(super) fn claude_sessions_dir(home: &Path) -> PathBuf {
    std::fs::canonicalize(home)
        .unwrap_or_else(|_| home.to_path_buf())
        .join(".claude")
        .join("sessions")
}

/// Watches the live Claude session directory non-recursively, falling back to its nearest
/// existing ancestor until the directory appears. `current` holds the watched path and
/// whether it is the sessions directory itself.
pub(super) fn sync_claude_sessions_watch(
    watcher: &mut RecommendedWatcher,
    dir: &Path,
    current: &mut Option<(PathBuf, bool)>,
) {
    let (target, is_dir) = if dir.is_dir() {
        (
            std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()),
            true,
        )
    } else {
        let Some(ancestor) = nearest_existing_ancestor(dir) else {
            return;
        };
        (std::fs::canonicalize(&ancestor).unwrap_or(ancestor), false)
    };
    let already_watched = current.as_ref().is_some_and(|(watched, watched_is_dir)| {
        *watched == target && (*watched_is_dir || !is_dir)
    });
    if already_watched {
        return;
    }
    if let Some((previous, _)) = current.take() {
        let _ = watcher.unwatch(&previous);
    }
    if watcher.watch(&target, RecursiveMode::NonRecursive).is_ok() {
        *current = Some((target, is_dir));
    }
}

/// Transcript paths for the live Claude records that just changed.
///
/// A record that vanished means the process exited, so its last known transcript is returned
/// once more; re-emitting it marks the chat not working and drops it out of the inbox.
pub(super) fn changed_live_claude_transcripts(
    home: &Path,
    changed: &HashSet<PathBuf>,
    known: &mut HashMap<PathBuf, PathBuf>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in changed {
        match live_claude_record(path).and_then(|record| claude_transcript(home, &record)) {
            Some(transcript) => {
                known.insert(path.clone(), transcript.clone());
                out.push(transcript);
            }
            None => {
                if !path.exists()
                    && let Some(transcript) = known.remove(path)
                {
                    out.push(transcript);
                }
            }
        }
    }
    if known.len() > MAX_TRACKED_LIVE_CLAUDE_SESSIONS {
        known.retain(|path, _| path.exists());
    }
    out
}

fn live_claude_record(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CLAUDE_SESSION_RECORD_BYTES {
        return None;
    }
    let record: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    if record
        .get("pid")
        .and_then(Value::as_i64)
        .is_some_and(is_oneshot_or_worker_claude_process)
        || record
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "interactive")
    {
        return None;
    }
    Some(record)
}

/// The transcript a live Claude record is writing, derived from the record's `cwd` exactly as
/// the CLI encodes its project directory.
fn claude_transcript(home: &Path, record: &Value) -> Option<PathBuf> {
    let session_id = record
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let cwd = record
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let project_dir = crate::providers::claude::sanitize_claude_project_dir(cwd);
    let file_name = format!("{session_id}.jsonl");
    crate::providers::claude::claude_discovery_roots(home)
        .into_iter()
        .map(|root| root.join(&project_dir).join(&file_name))
        .find(|path| path.is_file() && !is_subagent_transcript_path(path))
}

/// Normalizes a watch path across Windows 8.3 short paths, `\\?\` verbatim prefixes,
/// and mixed separators so `notify` event paths match watched targets reliably.
pub(super) fn normalize_watch_path(path: &Path) -> PathBuf {
    let mut suffix = Vec::new();
    let mut current = path.to_path_buf();
    let canonical = loop {
        if let Ok(canon) = std::fs::canonicalize(&current) {
            break Some(canon);
        }
        let Some(name) = current.file_name() else {
            break None;
        };
        suffix.push(name.to_os_string());
        if !current.pop() {
            break None;
        }
    };
    let normalized = match canonical {
        Some(mut base) => {
            for part in suffix.into_iter().rev() {
                base.push(part);
            }
            base
        }
        None => path.to_path_buf(),
    };
    #[cfg(windows)]
    if let Some(raw) = normalized.to_str()
        && let Some(stripped) = raw.strip_prefix(r"\\?\")
        && !stripped.starts_with("UNC\\")
    {
        return PathBuf::from(stripped);
    }
    normalized
}

pub(super) fn session_watch_targets(
    home: &Path,
    id: &str,
    source: &Path,
    agent: AgentKind,
) -> Vec<PathBuf> {
    let mut targets = vec![normalize_watch_path(source)];
    if agent == AgentKind::Antigravity {
        let native = crate::providers::antigravity::transcript_target(home, id, source);
        if native.ends_with(".system_generated/logs/transcript.jsonl") {
            targets.push(normalize_watch_path(
                &native.with_file_name("transcript_full.jsonl"),
            ));
        }
        if native != source {
            targets.push(normalize_watch_path(&native));
        }
    }
    targets
}

pub(super) fn sync_session_watches(
    watcher: &mut RecommendedWatcher,
    targets: &[PathBuf],
    current: &mut HashSet<PathBuf>,
) -> Result<()> {
    let desired: HashSet<_> = targets
        .iter()
        .filter_map(|target| {
            target
                .parent()
                .and_then(|parent| parent.ancestors().find(|p| p.is_dir()))
                .map(Path::to_path_buf)
        })
        .collect();
    for path in desired.difference(current) {
        watcher.watch(path, RecursiveMode::NonRecursive)?;
    }
    for path in current.difference(&desired) {
        let _ = watcher.unwatch(path);
    }
    *current = desired;
    Ok(())
}

pub(super) fn is_ignored_read_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Access(
            AccessKind::Open(_)
                | AccessKind::Read
                | AccessKind::Any
                | AccessKind::Other
                | AccessKind::Close(AccessMode::Read | AccessMode::Other | AccessMode::Any)
        )
    )
}

#[derive(Clone, Copy, Default)]
pub(super) struct FileUpdate {
    /// The transcript moved, so the chat's sidebar summary is stale.
    pub changed: bool,
    /// More complete lines are waiting than one wakeup may read.
    pub needs_more: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_file_update(
    home: &Path,
    session_id: &str,
    path: &Path,
    agent: AgentKind,
    consumed_offset: &mut u64,
    last_probe: &mut String,
    awaiting_stop_hook_rewrite: &mut bool,
    process_mgr: &Arc<ProcessManager>,
    out_tx: &mpsc::UnboundedSender<ServerEvent>,
) -> FileUpdate {
    let mut update = FileUpdate::default();
    if !path.is_file() {
        return update;
    }

    for chunk_idx in 0..MAX_DELTA_CHUNKS_PER_WAKEUP {
        let prev_offset = *consumed_offset;
        let delta = match read_history_delta(agent, path, prev_offset, Some(last_probe.as_str())) {
            Ok(d) => d,
            Err(_) => break,
        };

        let must_reload = match &delta {
            DeltaRead::Unchanged { .. } => break,
            DeltaRead::ResetRequired { .. } => true,
            // The draft went out in an earlier delta, and only a full page can retract it.
            DeltaRead::Appended {
                first_turn_outcome, ..
            } => {
                *awaiting_stop_hook_rewrite
                    && *first_turn_outcome == FirstTurnOutcome::FinalAssistantText
            }
        };
        if must_reload {
            if let Ok(page) = crate::continuity::read_page(
                home,
                session_id,
                agent,
                path,
                None,
                Some(DEFAULT_HISTORY_MAX_BYTES),
                Some(200),
                None,
            ) {
                *consumed_offset = page
                    .latest_offset
                    .saturating_sub(crate::continuity::base(home, session_id));
                *last_probe = page.probe_sha256.clone();
                *awaiting_stop_hook_rewrite = page.pending_stop_hook_block;
                let _ = out_tx.send(ServerEvent::History {
                    session_id: session_id.to_string(),
                    messages: page.messages,
                    oldest_offset: Some(page.oldest_offset),
                    latest_offset: Some(page.latest_offset),
                    has_more: page.has_more,
                    file_size: Some(page.file_size),
                    file_mtime_ms: Some(page.file_mtime_ms),
                    probe_sha256: Some(page.probe_sha256),
                    todos: page.todos,
                });
                update.changed = true;
            }
            return update;
        }
        let DeltaRead::Appended {
            mut messages,
            latest_offset,
            probe_sha256,
            todos,
            tail_activity,
            pending_stop_hook_block,
            first_turn_outcome,
            ..
        } = delta
        else {
            break;
        };

        // Thinking and metadata alone leave the wait as it was.
        if pending_stop_hook_block {
            *awaiting_stop_hook_rewrite = true;
        } else if first_turn_outcome != FirstTurnOutcome::None {
            *awaiting_stop_hook_rewrite = false;
        }
        *consumed_offset = latest_offset;
        *last_probe = probe_sha256.clone();
        update.changed = true;

        let meta = path.metadata().ok();
        let file_size = meta.as_ref().map(|m| m.len()).unwrap_or(latest_offset);
        let mtime_ms = meta
            .and_then(|m| m.modified().ok())
            .map(system_time_ms)
            .unwrap_or_else(now_ms);
        let working = compute_semantic_working(
            process_mgr.is_session_busy(session_id),
            tail_activity,
            mtime_ms,
            now_ms(),
        );
        let handover = crate::continuity::load(home, session_id).ok().flatten();
        let base = handover.as_ref().map_or(0, |h| h.previous_end);
        crate::continuity::strip_context(&mut messages);
        if agent == AgentKind::Antigravity {
            crate::providers::antigravity::merge_delivered_prompts(
                home,
                path,
                prev_offset,
                &mut messages,
            );
        }
        for message in &mut messages {
            if let Some((start, end)) = message.source_byte_range {
                message.source_byte_range = Some((start + base, end + base));
            }
        }
        if !messages.is_empty() || !todos.is_empty() {
            let _ = out_tx.send(ServerEvent::HistoryAppend {
                session_id: session_id.to_string(),
                messages,
                latest_offset: Some(latest_offset + base),
                working: Some(working),
                todos,
                probe_sha256: Some(probe_sha256),
            });
        }

        if latest_offset <= prev_offset || latest_offset >= file_size {
            break;
        }
        if chunk_idx + 1 == MAX_DELTA_CHUNKS_PER_WAKEUP {
            update.needs_more = true;
        }
    }

    update
}

/// Refreshes the chat's sidebar row on the background lane.
///
/// The summary scans processes and legacy state under locks the background lane also takes, so
/// running it on the chat lane would make the next reply wait for a session scan. While one is
/// queued, later appends add nothing: it reads the transcript when it runs.
pub(super) fn queue_session_updated(
    disk_tx: Option<&std::sync::mpsc::Sender<DiskJob>>,
    queued: &Arc<AtomicBool>,
    home: &Path,
    path: &Path,
    agent: AgentKind,
    process_mgr: &Arc<ProcessManager>,
    out_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    if queued.swap(true, Ordering::AcqRel) {
        return;
    }
    let queued = Arc::clone(queued);
    let home = home.to_path_buf();
    let path = path.to_path_buf();
    let process_mgr = Arc::clone(process_mgr);
    let out_tx = out_tx.clone();
    let job: DiskJob = Box::new(move || {
        // Cleared before reading, so an append during the read queues a fresh summary.
        queued.swap(false, Ordering::AcqRel);
        emit_session_updated(&home, &path, agent, &process_mgr, &out_tx);
    });
    match disk_tx {
        Some(tx) => {
            let _ = tx.send(job);
        }
        None => job(),
    }
}

pub(super) fn emit_session_updated(
    home: &Path,
    path: &Path,
    agent: AgentKind,
    process_mgr: &Arc<ProcessManager>,
    out_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    if agent == AgentKind::Claude && is_subagent_transcript_path(path) {
        return;
    }
    let metadata = MetadataStore::load(home);
    let archive = ArchiveStore::load(home);
    let live = LiveActivity::cached(home);
    let active_ids = process_mgr.active_session_ids();
    let connected_ids = process_mgr.connected_session_ids();
    let server_workspaces = crate::server_workspaces::ServerWorkspaceIndex::load_default_cached();
    let ctx = DiscoveryContext {
        active_session_ids: &active_ids,
        active_session_pids: &process_mgr.active_session_pids(),
        connected_session_ids: &connected_ids,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived: true,
        server_workspaces: &server_workspaces,
    };
    let mtime_ms = path
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .map(system_time_ms)
        .unwrap_or_else(now_ms);
    let mut summary = summarize_session_by_agent(agent, path, mtime_ms, &ctx);
    crate::subworkers::populate(
        home,
        std::slice::from_mut(&mut summary),
        &metadata,
        ctx.active_session_pids,
    );
    if agent == AgentKind::Codex && summary.archived {
        return;
    }
    crate::providers::repo_favicon::populate(home, std::slice::from_mut(&mut summary));
    process_mgr.send_session_updated(out_tx, summary);
}

pub(super) fn sync_dir_watches(
    watcher: &mut RecommendedWatcher,
    desired_roots: &[(PathBuf, AgentKind)],
    watched_roots: &mut Vec<(PathBuf, AgentKind)>,
    watched_root_set: &mut HashSet<PathBuf>,
    watched_ancestors: &mut HashSet<PathBuf>,
    scan_new_roots: bool,
) -> Vec<PathBuf> {
    let mut discovered_jsonl = Vec::new();
    for (root, agent) in desired_roots {
        if root.is_dir() {
            let canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            if !watched_root_set.contains(&canon)
                && watcher.watch(&canon, RecursiveMode::Recursive).is_ok()
            {
                watched_root_set.insert(canon.clone());
                watched_roots.push((canon.clone(), *agent));
                if scan_new_roots {
                    for entry in WalkDir::new(&canon)
                        .max_depth(5)
                        .into_iter()
                        .filter_entry(keep_watch_dir_entry)
                        .flatten()
                    {
                        let ep = entry.path();
                        if ep.is_file()
                            && ep.extension().and_then(|e| e.to_str()) == Some("jsonl")
                            && (*agent != AgentKind::Claude || !is_subagent_transcript_path(ep))
                        {
                            discovered_jsonl.push(ep.to_path_buf());
                        }
                    }
                }
            }
        } else if let Some(ancestor) = nearest_existing_ancestor(root) {
            let canon_anc = std::fs::canonicalize(&ancestor).unwrap_or(ancestor);
            if !watched_ancestors.contains(&canon_anc)
                && !watched_root_set.contains(&canon_anc)
                && watcher
                    .watch(&canon_anc, RecursiveMode::NonRecursive)
                    .is_ok()
            {
                watched_ancestors.insert(canon_anc);
            }
        }
    }
    discovered_jsonl
}

pub(super) fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut cur = path.parent();
    while let Some(p) = cur {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
        cur = p.parent();
    }
    None
}

pub(super) fn desired_provider_watch_roots(home: &Path) -> Vec<(PathBuf, AgentKind)> {
    let base_home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let mut candidates: Vec<(PathBuf, AgentKind)> = Vec::new();

    if let Ok(cfg) = std::env::var("CLAUDE_CONFIG_DIR") {
        let trimmed = cfg.trim();
        if !trimmed.is_empty() {
            let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
                base_home.join(rest)
            } else {
                PathBuf::from(trimmed)
            };
            candidates.push((expanded.join("projects"), AgentKind::Claude));
        }
    }
    candidates.push((
        base_home.join(".claude").join("projects"),
        AgentKind::Claude,
    ));
    candidates.push((
        base_home.join(".config").join("claude").join("projects"),
        AgentKind::Claude,
    ));

    if let Ok(codex_home) = std::env::var("CODEX_HOME") {
        let trimmed = codex_home.trim();
        if !trimmed.is_empty() {
            let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
                base_home.join(rest)
            } else {
                PathBuf::from(trimmed)
            };
            candidates.push((expanded.join("sessions"), AgentKind::Codex));
        }
    }
    candidates.push((base_home.join(".codex").join("sessions"), AgentKind::Codex));
    candidates.push((base_home.join(".multibot/codex"), AgentKind::Codex));
    candidates.extend(
        crate::providers::pi::pi_discovery_roots(&base_home)
            .into_iter()
            .map(|p| (p, AgentKind::Pi)),
    );
    candidates.extend(
        crate::providers::cursor::cursor_discovery_roots(&base_home)
            .into_iter()
            .map(|p| (p, AgentKind::Cursor)),
    );

    candidates.push((
        base_home.join(".multibot").join("history"),
        AgentKind::Antigravity,
    ));
    candidates.push((
        base_home.join(".gemini").join("antigravity").join("brain"),
        AgentKind::Antigravity,
    ));
    candidates.push((
        base_home.join(".gemini").join("jetski").join("brain"),
        AgentKind::Antigravity,
    ));
    candidates.push((
        base_home.join(".antigravity").join("sessions"),
        AgentKind::Antigravity,
    ));

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (root, agent) in candidates {
        if seen.insert(root.clone()) {
            out.push((root, agent));
        }
    }
    out
}

pub(super) fn classify_agent_for_path(
    path: &Path,
    roots: &[(PathBuf, AgentKind)],
) -> Option<AgentKind> {
    if crate::providers::antigravity::is_delivered_prompts_path(path) {
        return None;
    }
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    for (root, agent) in roots {
        if canon.starts_with(root) {
            if *agent == AgentKind::Cursor
                && root.ends_with("projects")
                && path.is_file()
                && !crate::providers::cursor::is_native_transcript(&canon, root)
            {
                return None;
            }
            return Some(*agent);
        }
    }
    None
}
