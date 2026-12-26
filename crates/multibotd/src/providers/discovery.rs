use super::*;

#[cfg(test)]
/// Parsing-level discovery for provider tests: returns every transcript on disk, because
/// these tests check what a provider parses, not which chats the desktop lists.
pub fn discover_all_sessions(home: &Path, limit: usize) -> Vec<SessionSummary> {
    discover_all_sessions_owned(home, limit, true)
}

/// Test-only entry point: loads daemon state from `home` and discovers sessions.
#[cfg(test)]
pub fn discover_all_sessions_owned(
    home: &Path,
    limit: usize,
    include_archived: bool,
) -> Vec<SessionSummary> {
    let metadata = MetadataStore::load(home);
    let archive = ArchiveStore::load(home);
    let live = LiveActivity::load(home);
    let none = HashSet::new();
    // Read the legacy state seeded under the fake `home`, never this host's real state dir:
    // tests assert against ids sampled from a real machine, so a live index would leak its
    // names into the assertions.
    let server_workspaces = ServerWorkspaceIndex::load_from_state_dir(
        &home.join(".local").join("state").join("multiprompt"),
    );
    let ctx = DiscoveryContext {
        active_session_ids: &none,
        active_session_pids: &std::collections::HashMap::new(),
        connected_session_ids: &none,
        metadata: &metadata,
        archive: &archive,
        live: &live,
        include_archived,
        server_workspaces: &server_workspaces,
    };
    discover_all_sessions_with_ctx(home, limit, &ctx)
}

/// Returns the sessions the desktop should show, newest first.
///
/// By default a session is shown only when it is not archived and something still holds it
/// open: this daemon (`active_session_ids` / `connected_session_ids`), a record this daemon
/// wrote in `metadata.json`, or a live legacy Multiprompt chat (host process or terminal
/// session). A transcript nothing points at is history, not a session anyone is working in.
/// `ctx.include_archived` widens this to everything.
pub fn discover_all_sessions_with_ctx(
    home: &Path,
    limit: usize,
    ctx: &DiscoveryContext<'_>,
) -> Vec<SessionSummary> {
    let mut all = Vec::new();
    let mut seen_ids = HashSet::new();
    // Filtering happens during the directory walk, so the walk itself has to look past the
    // requested count and is capped to keep a huge history cheap.
    let per_provider_limit = if ctx.include_archived {
        limit.max(50)
    } else {
        limit.max(50).saturating_mul(4).min(ACTIVE_SCAN_FILE_CAP)
    };

    // A daemon-owned `~/.multibot/history/` file is named after a hash of its session id, so
    // its own name can never be matched. Deriving the exact paths up front keeps the walk from
    // parsing history files nothing holds open any more.
    let history_candidates: HashSet<PathBuf> = if ctx.include_archived {
        HashSet::new()
    } else {
        ctx.held_open_ids()
            // Archiving a Multibot-hosted chat keeps its `metadata.json` record, so the id
            // stays held open. Archived chats are history: they must not become a candidate.
            .filter(|id| !ctx.is_archived_id(id.as_str()))
            .map(|id| antigravity::hosted_history_path(home, id))
            .collect()
    };

    for provider in all_providers() {
        let keep = |path: &Path, _mtime_ms: i64| {
            ctx.include_archived || ctx.is_held_open_path(path, &history_candidates)
        };
        let paths = provider.discover_paths(home, per_provider_limit, &keep);
        for (path, mtime_ms) in paths {
            let summary = summarize_session(provider.as_ref(), &path, mtime_ms, ctx);
            // A daemon-owned history file is named after a hash, so the id it parses to is not
            // the session this daemon knows it by. Its exact path is the proof it is ours.
            // An archived chat is never shown by default, candidates or not.
            let shown =
                !summary.archived && (ctx.is_shown(&summary) || history_candidates.contains(&path));
            if !ctx.include_archived && !shown {
                continue;
            }
            seen_ids.insert((summary.agent, summary.id.clone()));
            all.push(summary);
        }
    }

    // Also include freshly spawned sessions recorded in metadata.json whose files
    // might not exist on disk yet.
    for (sid, meta) in &ctx.metadata.sessions {
        let Some(agent) = meta.agent else {
            continue;
        };
        if agent == AgentKind::Shell {
            continue;
        }
        if seen_ids.contains(&(agent, sid.clone())) {
            continue;
        }
        let Some(source_path) = meta.source_path.as_ref() else {
            continue;
        };
        let path = Path::new(source_path);
        if path.is_file() {
            let mtime_ms = path
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(system_time_ms)
                .unwrap_or(meta.updated_at_ms);
            let provider = provider_for(agent);
            let summary = summarize_session(provider.as_ref(), path, mtime_ms, ctx);
            let shown =
                !summary.archived && (ctx.is_shown(&summary) || history_candidates.contains(path));
            if !ctx.include_archived && !shown {
                continue;
            }
            seen_ids.insert((summary.agent, summary.id.clone()));
            all.push(summary);
            continue;
        }
        let title = meta
            .title
            .clone()
            .and_then(non_blank)
            .or_else(|| ctx.server_workspaces.name_for(sid).map(str::to_string))
            .unwrap_or_else(|| sid.clone());
        let summary = SessionSummary {
            id: sid.clone(),
            agent,
            title,
            cwd: meta.cwd.clone(),
            cwd_exists: meta.cwd.as_deref().map(|p| Path::new(p).is_dir()),
            source_path: source_path.clone(),
            workspace: meta.workspace.clone(),
            updated_at_ms: meta.updated_at_ms,
            working: ctx.active_session_ids.contains(sid),
            last_assistant_preview: Some("New chat".into()),
            last_turn_origin: if agent == AgentKind::Shell {
                TurnOrigin::System
            } else {
                TurnOrigin::Human
            },
            archived: ctx.is_archived(sid, path),
            archive_kill_process: ctx
                .archive
                .archived
                .get(sid)
                .is_some_and(|entry| entry.kill_process),
            ..Default::default()
        };
        if !ctx.include_archived && !ctx.is_shown(&summary) {
            continue;
        }
        all.push(summary);
        seen_ids.insert((agent, sid.clone()));
    }

    if ctx.include_archived {
        append_archived_sessions(ctx, &mut all);
    }

    let target_ids: HashSet<&str> = all
        .iter()
        .map(|s| s.id.as_str())
        .chain(ctx.metadata.sessions.iter().filter_map(|(id, meta)| {
            (meta.agent.is_some() && meta.source_path.is_some()).then_some(id.as_str())
        }))
        .chain(ctx.archive.archived.iter().filter_map(|(id, entry)| {
            entry
                .source_path
                .as_deref()
                .filter(|path| Path::new(path).is_file())
                .map(|_| id.as_str())
        }))
        .collect();
    let mut superseded = crate::continuity::superseded_sources(home, &target_ids);
    superseded.extend(
        ctx.live
            .superseded
            .iter()
            .filter(|entry| target_ids.contains(entry.1.as_str()))
            .map(|entry| entry.0.clone()),
    );
    let superseded_paths = crate::continuity::superseded_source_paths(home, &target_ids);
    let active_paths: HashSet<String> = ctx
        .metadata
        .sessions
        .iter()
        .filter(|(_, meta)| meta.archived != Some(true))
        .filter_map(|(_, meta)| {
            meta.agent?;
            meta.source_path.as_deref().map(canonical_source_path)
        })
        .collect();
    for session in &mut all {
        if superseded.contains(&session.id)
            && ctx.metadata.get(&session.id).and_then(|m| m.archived) != Some(false)
        {
            session.archived = true;
        }
        let canonical = canonical_source_path(&session.source_path);
        if (superseded_paths.contains(&session.source_path)
            || superseded_paths.contains(&canonical))
            && !active_paths.contains(&canonical)
        {
            session.archived = true;
        }
    }
    all.retain(|s| ctx.include_archived || !s.archived);
    deduplicate_sessions(home, &mut all, ctx.metadata);
    all.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
    all.truncate(limit);
    for session in &mut all {
        claude_permissions::populate(home, session);
    }
    repo_favicon::populate(home, &mut all);
    all
}

fn canonical_source_path(source: &str) -> String {
    let path = Path::new(source);
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical.to_string_lossy().into_owned()
}

pub(super) fn deduplicate_sessions(
    home: &Path,
    sessions: &mut Vec<SessionSummary>,
    metadata: &MetadataStore,
) {
    let mut unique: Vec<(PathBuf, SessionSummary)> = Vec::new();
    for session in sessions.drain(..) {
        let source = Path::new(&session.source_path);
        let resolved = if session.agent == AgentKind::Antigravity
            && source.starts_with(home.join(".multibot/history"))
        {
            antigravity::resolve_transcript(home, &session.id, source)
        } else {
            source.to_path_buf()
        };
        let canonical = fs::canonicalize(&resolved).unwrap_or(resolved);
        let native = metadata
            .get(&session.id)
            .and_then(|m| m.native_session_id.as_deref());
        let duplicate = unique.iter_mut().find(|(path, other)| {
            let other_native = metadata
                .get(&other.id)
                .and_then(|m| m.native_session_id.as_deref());
            session.agent == other.agent
                && (*path == canonical
                    || session.id == other.id
                    || native == Some(other.id.as_str())
                    || other_native == Some(session.id.as_str())
                    || (native.is_some() && native == other_native))
        });
        if let Some((path, other)) = duplicate {
            let working = other.working || session.working;
            let updated_at_ms = other.updated_at_ms.max(session.updated_at_ms);
            let priority = |s: &SessionSummary| {
                metadata
                    .get(&s.id)
                    .map_or(0, |m| session_metadata_priority(&s.id, m))
            };
            if (priority(&session), &session.id) > (priority(other), &other.id) {
                *other = session;
                *path = canonical;
            }
            other.working = working;
            other.updated_at_ms = updated_at_ms;
        } else {
            unique.push((canonical, session));
        }
    }
    sessions.extend(unique.into_iter().map(|(_, session)| session));
}

pub(super) fn append_archived_sessions(ctx: &DiscoveryContext<'_>, all: &mut Vec<SessionSummary>) {
    let mut seen_ids: HashSet<_> = all.iter().map(|s| (s.agent, s.id.clone())).collect();
    for (sid, entry) in &ctx.archive.archived {
        let (Some(agent), Some(source)) = (entry.agent, entry.source_path.as_deref()) else {
            continue;
        };
        if seen_ids.contains(&(agent, sid.clone())) {
            continue;
        }
        let mut summary = if agent == AgentKind::Shell {
            let mut shell = SessionSummary {
                id: sid.clone(),
                agent,
                title: sid.clone(),
                cwd: ctx.metadata.get(sid).and_then(|meta| meta.cwd.clone()),
                source_path: source.into(),
                updated_at_ms: entry.archived_at_ms,
                ..Default::default()
            };
            tmux::apply_metadata(&mut shell, ctx.metadata, ctx.server_workspaces, ctx.archive);
            shell
        } else {
            let path = Path::new(source);
            if !path.is_file() {
                continue;
            }
            let provider = provider_for(agent);
            summarize_session(provider.as_ref(), path, entry.archived_at_ms, ctx)
        };
        summary.id = sid.clone();
        summary.archived = true;
        summary.archive_kill_process = entry.kill_process;
        all.push(summary);
        seen_ids.insert((agent, sid.clone()));
    }
}

pub fn discover_lifecycle_sessions_with_ctx(
    home: &Path,
    limit: usize,
    ctx: &DiscoveryContext<'_>,
) -> Vec<SessionSummary> {
    let live_ctx = DiscoveryContext {
        include_archived: false,
        ..*ctx
    };
    let mut sessions = discover_live_sessions_with_ctx(home, limit, &live_ctx);
    append_archived_sessions(ctx, &mut sessions);
    repo_favicon::populate(home, &mut sessions);
    sessions.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
    sessions
}

pub fn discover_live_sessions_with_ctx(
    home: &Path,
    limit: usize,
    ctx: &DiscoveryContext<'_>,
) -> Vec<SessionSummary> {
    let mut sessions = discover_all_sessions_with_ctx(home, limit, ctx);
    let mut shells = tmux::discover_sessions();
    shells.extend(win_shell::discover_sessions(ctx.metadata));
    for shell in &mut shells {
        tmux::apply_metadata(shell, ctx.metadata, ctx.server_workspaces, ctx.archive);
    }
    shells.retain(|shell| ctx.include_archived || !shell.archived);
    // Prefer live shell details to archive metadata for shells that can still be attached.
    sessions.retain(|session| {
        !shells
            .iter()
            .any(|shell| shell.agent == session.agent && shell.id == session.id)
    });
    // The transcript limit must never hide a live terminal.
    sessions.extend(shells);
    crate::subworkers::populate(home, &mut sessions, ctx.metadata, ctx.active_session_pids);
    crate::board_pulse::populate(home, &mut sessions, ctx.metadata);
    crate::proactive::populate(home, &mut sessions);
    repo_favicon::populate(home, &mut sessions);
    sessions.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
    sessions
}

impl DiscoveryContext<'_> {
    /// Multibot's own archive plus the legacy desktop's, which stays read-only (Invariant #2).
    pub fn is_archived(&self, session_id: &str, source_path: &Path) -> bool {
        self.is_archived_id(session_id) || self.live.is_legacy_archived(session_id, source_path)
    }

    /// Archived by id alone, for ids whose transcript path is not known yet.
    fn is_archived_id(&self, session_id: &str) -> bool {
        self.archive.is_archived(session_id)
            || self.metadata.get(session_id).and_then(|m| m.archived) == Some(true)
            || self.live.legacy_archived_ids.contains(session_id)
    }

    /// Whether an already-summarized session belongs in the default list.
    ///
    /// Nothing else counts: a transcript that is not archived but that no daemon, metadata
    /// record or live legacy chat holds open is history and must not cost RAM or latency.
    pub(crate) fn is_shown(&self, summary: &SessionSummary) -> bool {
        !summary.archived && self.holds_open(&summary.id)
    }

    /// Whether this daemon, its metadata, or a live legacy chat holds the session open.
    fn holds_open(&self, session_id: &str) -> bool {
        self.active_session_ids.contains(session_id)
            || self.connected_session_ids.contains(session_id)
            || self.metadata.get(session_id).is_some()
            || self.live.is_live(session_id)
    }

    /// Every id anything still holds open, daemon state, metadata and live legacy chats.
    fn held_open_ids(&self) -> impl Iterator<Item = &String> {
        self.active_session_ids
            .iter()
            .chain(self.connected_session_ids.iter())
            .chain(self.metadata.sessions.keys())
            .chain(self.live.ids.iter())
    }

    /// Matches a transcript file against the sessions anything holds open, before it is
    /// parsed, so walking tens of thousands of dead transcripts stays cheap.
    ///
    /// Antigravity names its transcript `transcript.jsonl` under a conversation-uuid folder,
    /// so every path component is checked, not just the file stem. Codex names a rollout
    /// `rollout-<date>-<uuid>.jsonl`, so a held-open id that is a suffix of the stem matches.
    pub(crate) fn is_held_open_path(
        &self,
        path: &Path,
        history_candidates: &HashSet<PathBuf>,
    ) -> bool {
        let file_name = path.file_name().and_then(|n| n.to_str());
        if let Some(stem) = file_name.map(|n| {
            n.strip_suffix(".jsonl")
                .or_else(|| n.strip_suffix(".history"))
                .unwrap_or(n)
        }) && self.holds_open(stem)
        {
            return true;
        }
        // A daemon-owned Antigravity history file is named after a hash of its session id, so
        // its name cannot be matched against the id directly. `history_candidates` carries the
        // exact paths derived from the ids anything holds open.
        if history_candidates.contains(path) {
            return true;
        }
        if let Some(name) = file_name
            && (name.starts_with("rollout-") || name.contains('_'))
            && self
                .held_open_ids()
                .any(|id| !self.is_archived_id(id) && is_uuid_suffix(id, name))
        {
            return true;
        }
        path.components()
            .filter_map(|c| c.as_os_str().to_str())
            .any(|part| {
                self.live.ids.contains(part)
                    || self.live.tmux_names.contains(part)
                    || self.holds_open(part)
            })
    }
}
