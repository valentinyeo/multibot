use super::*;

/// True when a title has something in it once trimmed, so an empty hint never wins a slot.
pub(super) fn non_blank(title: String) -> Option<String> {
    (!title.trim().is_empty()).then_some(title)
}

/// True when a live id such as a Codex session uuid ends the file name's last path segment.
pub(super) fn is_uuid_suffix(id: &str, file_name: &str) -> bool {
    file_name
        .strip_suffix(".jsonl")
        .unwrap_or(file_name)
        .ends_with(id)
}

fn claude_model_family(model: &str) -> String {
    let lowered = model.trim().to_ascii_lowercase();
    let stripped = lowered.strip_prefix("claude-").unwrap_or(&lowered);
    stripped
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_string()
}

/// True when the transcript's latest model still belongs to the model the user persisted,
/// so a fresh pick only replaces stale reported models and aliases keep their nicer label.
fn model_family_matches(agent: AgentKind, reported: &str, persisted: &str) -> bool {
    let reported = reported.trim();
    let persisted = persisted.trim();
    if reported.is_empty() || persisted.is_empty() {
        return false;
    }
    match agent {
        AgentKind::Claude => claude_model_family(reported) == claude_model_family(persisted),
        AgentKind::Antigravity => {
            let reported = reported.to_ascii_lowercase();
            let persisted = persisted.to_ascii_lowercase();
            reported == persisted
                || reported
                    .strip_prefix(persisted.as_str())
                    .is_some_and(|suffix| suffix.starts_with('-'))
        }
        _ => reported.eq_ignore_ascii_case(persisted),
    }
}

/// The id `claude --resume`, `codex resume` or `agy --conversation` takes for this chat.
///
/// A chat stored under `.multibot` carries an id Multibot minted, which the agent's CLI has
/// never heard of, so it has no resume id until its first turn records the native one. Only
/// chats with a transcript get here, so a chat nobody has written to yet reports none either.
pub(super) fn native_resume_id(
    agent: AgentKind,
    session_id: &str,
    source_path: &Path,
    recorded: Option<&str>,
) -> Option<String> {
    let own_id = || {
        let hosted = source_path
            .components()
            .any(|part| part.as_os_str() == ".multibot");
        (!hosted && antigravity::is_conversation_id(session_id)).then(|| session_id.to_string())
    };
    match agent {
        AgentKind::Claude | AgentKind::Codex => recorded.map(str::to_string).or_else(own_id),
        AgentKind::Antigravity => recorded
            .filter(|id| antigravity::is_conversation_id(id))
            .map(str::to_string)
            .or_else(|| antigravity::brain_conversation_id(source_path))
            .or_else(own_id),
        AgentKind::Pi | AgentKind::Cursor | AgentKind::Shell => None,
    }
}

pub fn summarize_session_by_agent(
    agent: AgentKind,
    path: &Path,
    mtime_ms: i64,
    ctx: &DiscoveryContext<'_>,
) -> SessionSummary {
    let provider = provider_for(agent);
    summarize_session(provider.as_ref(), path, mtime_ms, ctx)
}

pub fn summarize_session(
    provider: &dyn AgentProvider,
    path: &Path,
    file_mtime_ms: i64,
    ctx: &DiscoveryContext<'_>,
) -> SessionSummary {
    let header = provider.extract_header_meta(path);
    let resolved;
    let original_path = path;
    let path = if provider.kind() == AgentKind::Antigravity
        && let Some(home) = path.parent().and_then(Path::parent).and_then(Path::parent)
        && path.starts_with(home.join(".multibot/history"))
    {
        resolved = antigravity::resolve_transcript(
            home,
            header.session_id_hint.as_deref().unwrap_or(""),
            path,
        );
        resolved.as_path()
    } else {
        path
    };
    let file_mtime_ms = if path != original_path {
        path.metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .map(system_time_ms)
            .unwrap_or(file_mtime_ms)
    } else {
        file_mtime_ms
    };
    let mut tail = read_tail_slice_for_summary(provider, path);
    if provider.kind() == AgentKind::Antigravity {
        antigravity::overlay_latest_notice(path, &mut tail);
    }

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.strip_suffix(".history").unwrap_or(s))
        .unwrap_or("session")
        .to_string();

    let id = header
        .session_id_hint
        .clone()
        .or_else(|| tail.session_id_hint.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(stem);

    let mut alias_active = ctx.active_session_ids.contains(&id);
    let mut updated_at_ms = file_mtime_ms;
    let canonical_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let id = ctx
        .metadata
        .sessions
        .iter()
        .filter(|(sid, m)| {
            m.agent.is_none_or(|agent| agent == provider.kind())
                && ((provider.kind() == AgentKind::Antigravity && sid.as_str() == id)
                    || m.native_session_id.as_deref() == Some(id.as_str())
                    || m.source_path.as_deref().is_some_and(|source| {
                        let source = Path::new(source);
                        fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf())
                            == canonical_path
                    }))
        })
        .inspect(|(sid, m)| {
            alias_active |= ctx.active_session_ids.contains(sid.as_str());
            updated_at_ms = updated_at_ms.max(m.updated_at_ms);
        })
        .max_by_key(|(sid, m)| (session_metadata_priority(sid, m), *sid))
        .map(|(sid, _)| sid.clone())
        .unwrap_or(id);
    let meta_entry = ctx.metadata.get(&id);

    // The newest message the person actually typed. Automated `[Message from ...]`, cron and
    // `[agent-loop]` turns never count, so a burst of them cannot bury real work, and a chat
    // driven only by automation reports `None`.
    let tail_human_input_ms = if provider.kind() == AgentKind::Shell {
        None
    } else {
        tail.messages
            .iter()
            .rev()
            .filter(|msg| msg.role == MessageRole::User)
            .filter(|msg| classify_user_turn(&msg.text) == TurnOrigin::Human)
            .find_map(|msg| msg.timestamp_ms)
    };
    // The daemon's own `metadata.json` keeps the timestamp when more than a tail slice of
    // automated turns has scrolled the user's message out of the file tail.
    let last_human_input_ms = [
        meta_entry.and_then(|m| m.last_human_input_ms),
        tail_human_input_ms,
    ]
    .into_iter()
    .flatten()
    .max();

    let cwd = meta_entry
        .and_then(|m| m.cwd.clone())
        .or_else(|| tail.cwd.clone())
        .or(header.cwd);

    let title = meta_entry
        .and_then(|m| m.title.clone())
        .and_then(non_blank)
        // A chat the user renamed in the legacy app keeps that name here, so the same chat
        // reads `"Poteto"` in both apps instead of its first prompt.
        .or_else(|| ctx.server_workspaces.name_for(&id).map(str::to_string))
        // A Claude session launched with `-n "inne Design Lead"` publishes that name under
        // `~/.claude/sessions/<pid>.json`, which beats a raw UUID or a long first turn.
        .or_else(|| ctx.live.live_names.get(&id).cloned().and_then(non_blank))
        .or_else(|| tail.title_hint.clone().and_then(non_blank))
        .or_else(|| header.title_hint.clone().and_then(non_blank))
        .unwrap_or_else(|| id.clone());

    let now = now_ms();
    let working = compute_semantic_working(
        alias_active || ctx.active_session_ids.contains(&id),
        tail.tail_activity,
        file_mtime_ms,
        now,
    );

    let (last_turn_origin, needs_attention) =
        turn_attention(provider.kind(), working, false, &tail);
    let last_assistant_id = tail.last_assistant_id;
    let last_assistant_preview = tail
        .last_assistant_preview
        .or_else(|| Some("New chat".into()));
    let last_assistant_ms = match (tail.last_assistant_ms, &last_assistant_id) {
        (Some(ts), _) => Some(ts),
        (None, Some(_)) => Some(file_mtime_ms),
        (None, None) => None,
    };

    let todos_done = tail
        .todos
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count() as u32;
    let todos_total = tail.todos.len() as u32;

    let persisted_model = meta_entry
        .and_then(|m| m.model.as_deref())
        .filter(|m| !m.trim().is_empty())
        .map(|m| {
            if provider.kind() == AgentKind::Claude {
                crate::providers::claude::format_claude_model(m)
            } else {
                m.to_string()
            }
        });
    // A picked model that differs from the last transcript turn must win immediately, before
    // the next turn writes a new model line. A same-family alias keeps the transcript label.
    let reported_model = tail.model.or(header.model);
    let model = match (reported_model, persisted_model) {
        (Some(reported), Some(persisted)) => {
            // A chat moved to a newer release shows it before the next turn writes it down.
            if model_family_matches(provider.kind(), &reported, &persisted)
                && !is_newer_model(provider.kind(), &persisted, &reported)
            {
                Some(reported)
            } else {
                Some(persisted)
            }
        }
        (reported, None) => reported,
        (None, persisted) => persisted,
    };
    let effort = meta_entry
        .and_then(|m| m.effort)
        .or(tail.effort)
        .or(header.effort);

    SessionSummary {
        waiting_for_permission: false,
        effective_permission: tail.effective_permission.or(header.effective_permission),
        full_access_disabled: false,
        blocked_reason: None,
        native_session_id: native_resume_id(
            provider.kind(),
            &id,
            path,
            meta_entry.and_then(|m| m.native_session_id.as_deref()),
        ),
        id: id.clone(),
        agent: provider.kind(),
        title,
        repo_favicon_hash: None,
        cwd_exists: cwd.as_deref().map(|p| Path::new(p).is_dir()),
        cwd,
        source_path: path.to_string_lossy().to_string(),
        updated_at_ms,
        working,
        subworkers: Vec::new(),
        board_pulse: None,
        proactive: None,
        shell_attached: None,
        last_assistant_id,
        last_assistant_preview,
        last_assistant_ms,
        todos_done,
        todos_total,
        needs_attention,
        last_turn_origin,
        last_human_input_ms,
        escalation: tail.escalation,
        archived: ctx.is_archived(&id, path),
        archive_kill_process: ctx
            .archive
            .archived
            .get(&id)
            .is_some_and(|entry| entry.kill_process),
        model,
        effort,
        context_tokens: tail.context_tokens,
        context_limit: tail.context_limit,
        workspace: meta_entry
            .and_then(|m| m.workspace.clone())
            .or_else(|| ctx.server_workspaces.workspace_for(&id).map(str::to_string)),
    }
}

pub(crate) fn classify_user_turn(text: &str) -> TurnOrigin {
    let text = text.trim_start();
    if text.starts_with("[Message from ") {
        TurnOrigin::CrossSession
    } else if [
        "[Worker done]",
        "[WORKER ALERT",
        "[ci-done]",
        "[release-done]",
        "[tests-done]",
        "[verify-done]",
        "Work Hypertask Board",
        "[Multibot heartbeat]",
        crate::proactive::PROMPT_TAG,
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
        || (text.starts_with("Work the ")
            && text
                .lines()
                .next()
                .is_some_and(|line| line.contains(" board:")))
        || (text.starts_with("<SYSTEM_MESSAGE>") && !antigravity::has_top_level_user_request(text))
    {
        TurnOrigin::Background
    } else {
        TurnOrigin::Human
    }
}

pub(super) fn turn_attention(
    agent: AgentKind,
    working: bool,
    waiting_for_permission: bool,
    tail: &ParsedSlice,
) -> (TurnOrigin, bool) {
    if agent == AgentKind::Shell {
        return (TurnOrigin::System, false);
    }
    let user = tail
        .messages
        .iter()
        .rposition(|msg| msg.role == MessageRole::User);
    let origin = if tail
        .last_background_trigger
        .is_some_and(|wake| user.is_none_or(|idx| idx < wake))
    {
        TurnOrigin::Background
    } else {
        user.map(|idx| classify_user_turn(&tail.messages[idx].text))
            .unwrap_or(TurnOrigin::Human)
    };
    if waiting_for_permission || tail.has_pending_question {
        return (origin, true);
    }
    let reply = tail
        .last_assistant_id
        .as_deref()
        .and_then(|id| {
            tail.messages
                .iter()
                .enumerate()
                .find(|(_, msg)| msg.id == id)
        })
        .filter(|(idx, _)| {
            user.is_none_or(|user| *idx > user)
                && tail.last_background_trigger.is_none_or(|wake| *idx > wake)
        });
    let completed = !working
        && matches!(
            tail.tail_activity,
            TailActivity::Idle | TailActivity::AwaitingUserInput
        )
        && reply.is_some();
    if !completed {
        return (origin, false);
    }
    match tail.escalation {
        Some(EscalationSignal::Notify) => return (origin, true),
        Some(EscalationSignal::Silent) => return (origin, false),
        None => {}
    }
    if origin == TurnOrigin::Human {
        return (origin, true);
    }
    if origin == TurnOrigin::Background {
        return (origin, false);
    }
    let escalates = reply.is_some_and(|(_, msg)| {
        let text = strip_system_reminders(&msg.text).to_ascii_lowercase();
        let mut in_code = false;
        text.lines().any(|line| {
            let line = line.trim();
            if line.starts_with("```") || line.starts_with("~~~") {
                in_code = !in_code;
                return false;
            }
            let prose = strip_reply_noise(line);
            !in_code
                && (prose.contains('?')
                    || [
                        "[notify]",
                        "[question]",
                        "[decision]",
                        "decision needed",
                        "waiting on you",
                    ]
                    .iter()
                    .any(|marker| prose.contains(marker)))
        })
    });
    (
        origin,
        completed && (origin == TurnOrigin::Human || escalates),
    )
}

/// Drop inline code spans and bare URLs, so a `?` inside them never reads as a question.
///
/// A plain scanner, so no Unicode `\S` tables are compiled while listing sessions.
pub(super) fn strip_reply_noise(line: &str) -> Cow<'_, str> {
    if !line.contains('`') && !line.contains("http") {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut copied = 0;
    let mut index = 0;
    while index < line.len() {
        let rest = &line[index..];
        if let Some(span) = code_span_len(rest).or_else(|| url_len(rest)) {
            out.push_str(&line[copied..index]);
            copied = index + span;
            index = copied;
            continue;
        }
        index += rest.chars().next().map_or(1, char::len_utf8);
    }
    if copied == 0 {
        return Cow::Borrowed(line);
    }
    out.push_str(&line[copied..]);
    Cow::Owned(out)
}

/// Length of the `` `code` `` span starting at `rest`, when one closes on this line.
fn code_span_len(rest: &str) -> Option<usize> {
    let opening = rest.len() - rest.trim_start_matches('`').len();
    if opening == 0 {
        return None;
    }
    let body = &rest[opening..];
    let close = body.find('`')?;
    let closing = body[close..].len() - body[close..].trim_start_matches('`').len();
    Some(opening + close + closing)
}

/// Length of the `http://` or `https://` token starting at `rest`.
fn url_len(rest: &str) -> Option<usize> {
    let scheme = if rest.starts_with("https://") {
        "https://"
    } else if rest.starts_with("http://") {
        "http://"
    } else {
        return None;
    };
    let body = &rest[scheme.len()..];
    let token = body.find(char::is_whitespace).unwrap_or(body.len());
    (token > 0).then_some(scheme.len() + token)
}

pub(super) fn reported_effort(value: Option<&str>) -> Option<EffortLevel> {
    match value? {
        "low" => Some(EffortLevel::Low),
        "medium" => Some(EffortLevel::Medium),
        "high" => Some(EffortLevel::High),
        "max" | "xhigh" => Some(EffortLevel::Max),
        _ => None,
    }
}

pub fn compute_semantic_working(
    has_active_hosted_pid: bool,
    tail_activity: TailActivity,
    file_mtime_ms: i64,
    now_ms: i64,
) -> bool {
    if has_active_hosted_pid {
        return true;
    }
    match tail_activity {
        TailActivity::Idle | TailActivity::AwaitingUserInput => false,
        TailActivity::Working => now_ms.saturating_sub(file_mtime_ms) <= WORKING_STALENESS_MS,
        TailActivity::Unknown => {
            let age = now_ms.saturating_sub(file_mtime_ms);
            (0..5_000).contains(&age)
        }
    }
}

/// Reads up to `max_lines` lines from the first `SUMMARY_HEADER_SCAN_BYTES` (64 KiB) of `path`.
///
/// Guarantees O(64 KiB) bounded memory even when an early JSONL line is multi-MiB (e.g. a
/// pasted screenshot on turn 1). If the file exceeds 64 KiB, only complete `\n`-terminated
/// lines within the first 64 KiB are returned; any truncated line crossing the 64 KiB boundary
/// is cleanly dropped rather than allocating >64 KiB or feeding truncated JSON to `serde_json`.
pub fn read_header_lines_bounded(path: &Path, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    if file
        .take((SUMMARY_HEADER_SCAN_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        return Vec::new();
    }
    if buf.is_empty() {
        return Vec::new();
    }

    let usable: &[u8] = if buf.len() <= SUMMARY_HEADER_SCAN_BYTES {
        &buf
    } else {
        let prefix = &buf[..SUMMARY_HEADER_SCAN_BYTES];
        match prefix.iter().rposition(|&b| b == b'\n') {
            Some(last_nl) => &prefix[..=last_nl],
            None => return Vec::new(),
        }
    };

    let mut lines = Vec::with_capacity(max_lines.min(32));
    let mut start = 0usize;
    while start < usable.len() && lines.len() < max_lines {
        let (end, next_start) = match usable[start..].iter().position(|&b| b == b'\n') {
            Some(rel) => (start + rel, start + rel + 1),
            None => (usable.len(), usable.len()),
        };
        let mut line_bytes = &usable[start..end];
        if let Some(stripped) = line_bytes.strip_suffix(b"\r") {
            line_bytes = stripped;
        }
        lines.push(String::from_utf8_lossy(line_bytes).into_owned());
        start = next_start;
    }
    lines
}

pub(super) fn read_tail_slice_for_summary(
    provider: &dyn AgentProvider,
    path: &Path,
) -> ParsedSlice {
    let (mut parsed, mut before) = read_summary_slice_before(provider, path, None);
    let scan_end = before;
    while before > 0
        && scan_end - before < MAX_RAW_SCAN_BYTES_PER_PAGE
        && (parsed.last_assistant_preview.is_none()
            || !parsed
                .messages
                .iter()
                .any(|msg| msg.role == MessageRole::User))
    {
        let (mut older, next) = read_summary_slice_before(provider, path, Some(before));
        if parsed.tail_activity == TailActivity::Unknown {
            parsed.tail_activity = older.tail_activity;
            parsed.has_pending_question = older.has_pending_question;
        }
        if next >= before {
            break;
        }
        before = next;
        let need_user = !parsed
            .messages
            .iter()
            .any(|msg| msg.role == MessageRole::User);
        let user_id = need_user
            .then(|| {
                older
                    .messages
                    .iter()
                    .rev()
                    .find(|msg| msg.role == MessageRole::User)
                    .map(|msg| msg.id.clone())
            })
            .flatten();
        let verdict_id = parsed
            .last_assistant_preview
            .is_none()
            .then_some(older.last_assistant_id.as_deref())
            .flatten();
        let wake_id = parsed
            .last_background_trigger
            .is_none()
            .then_some(older.last_background_trigger)
            .flatten()
            .and_then(|idx| older.messages.get(idx))
            .map(|msg| msg.id.clone());
        older.messages.retain(|msg| {
            user_id.as_deref() == Some(&msg.id)
                || verdict_id == Some(&msg.id)
                || wake_id.as_deref() == Some(&msg.id)
        });
        parsed.last_background_trigger = parsed
            .last_background_trigger
            .map(|idx| idx + older.messages.len())
            .or_else(|| wake_id.and_then(|id| older.messages.iter().position(|msg| msg.id == id)));
        older.messages.append(&mut parsed.messages);
        parsed.messages = older.messages;
        populate_last_assistant_fields(&mut parsed);
    }
    parsed
}

/// The model the transcript at `path` last ran on, read from its bounded tail and header only.
#[cold]
#[inline(never)]
pub(crate) fn last_recorded_model(agent: AgentKind, path: &Path) -> Option<String> {
    let provider = provider_for(agent);
    let (tail, _) = read_summary_slice_before(provider.as_ref(), path, None);
    tail.model
        .or_else(|| provider.extract_header_meta(path).model)
}

fn read_summary_slice_before(
    provider: &dyn AgentProvider,
    path: &Path,
    before: Option<u64>,
) -> (ParsedSlice, u64) {
    let Ok(mut file) = File::open(path) else {
        return (ParsedSlice::default(), 0);
    };
    let Ok(meta) = file.metadata() else {
        return (ParsedSlice::default(), 0);
    };
    let file_size = before.unwrap_or(meta.len()).min(meta.len());
    if file_size == 0 {
        return (ParsedSlice::default(), 0);
    }
    let read_len = (file_size as usize).min(SUMMARY_TAIL_SCAN_BYTES);
    let raw_start = file_size - read_len as u64;
    if file.seek(SeekFrom::Start(raw_start)).is_err() {
        return (ParsedSlice::default(), 0);
    }
    let mut buf = vec![0u8; read_len];
    if file.read_exact(&mut buf).is_err() {
        return (ParsedSlice::default(), 0);
    }
    let first_nl = buf.iter().position(|&b| b == b'\n');
    let (slice_start_idx, aligned_start) = if raw_start == 0 {
        (0, 0)
    } else if let Some(pos) = first_nl {
        (pos + 1, raw_start + pos as u64 + 1)
    } else {
        // Single line larger than 64 KiB with no '\n' in last 64 KiB; skip tail parse safely
        return (ParsedSlice::default(), 0);
    };
    let tail_slice = &buf[slice_start_idx..];
    let complete_len = tail_slice
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let tail_parsed = if complete_len > 0 {
        let parsed = provider.parse_slice(&tail_slice[..complete_len], aligned_start);
        if parsed
            .messages
            .iter()
            .any(|msg| !msg.id.starts_with("agy-native-") || !msg.text.trim().is_empty())
        {
            return (parsed, aligned_start);
        }
        parsed
    } else {
        ParsedSlice::default()
    };

    // Recover a straddling message without allocating an unbounded raw line. Base64 may
    // expand the raw record to 16 MiB; ordinary prose stays within the history line ceiling.
    if raw_start > 0
        && let Some(pos) = first_nl
    {
        let line_end = raw_start + pos as u64 + 1;
        let tail_complete = if complete_len > 0 {
            buf[slice_start_idx..slice_start_idx + complete_len].to_vec()
        } else {
            Vec::new()
        };
        let max_line = if tail_looks_like_base64(&buf[..=pos]) {
            MAX_SCRUB_RAW_LINE_BYTES
        } else {
            MAX_HISTORY_LINE_BYTES as u64
        };
        drop(buf);
        let max_back = max_line.saturating_sub(line_end - raw_start);
        if let Ok(Some(line_start)) =
            find_line_start_backward_bounded(&mut file, raw_start, max_back)
            && let Ok(Some(scrubbed)) = scrub_line_range_from_file(
                &mut file,
                line_start,
                line_end,
                MAX_HISTORY_LINE_BYTES - 1,
            )
        {
            let mut lines = Vec::new();
            lines.push(LineSlice {
                bytes: &scrubbed,
                start_offset: line_start,
                end_offset: line_end,
            });
            if !tail_complete.is_empty() {
                lines.extend(iter_complete_lines(&tail_complete, aligned_start));
            }
            return (provider.parse_lines(&lines), line_start);
        }
    }
    (tail_parsed, aligned_start)
}
