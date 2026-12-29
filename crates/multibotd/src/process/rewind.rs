//! Rewind: roll a chat back to just before one of its sent user messages.
//!
//! Every harness keeps the model's memory of a chat in its own store, so each one is rewound
//! where it lives:
//! - Claude resumes from the leaf of its `.jsonl`, so the transcript is cut before the message.
//! - Codex rewinds its thread over `codex app-server` `thread/revert`; the rollout is then cut
//!   at the same turn so the chat reads the same history the model now remembers.
//! - Antigravity keeps conversations in opaque files, so `agy acp` forks the conversation after
//!   the turn before the message. The chat stays one chat: the old transcript is frozen up to
//!   the message as a continuity segment, and the fork's transcript continues it.
//!
//! Planning only reads, one transcript line at a time, so a bad request changes nothing and a
//! long chat never sits in memory. The cut is a sibling temp file renamed over the transcript.

use super::harness_rename::{is_safe_session_id, transcript_under};
use super::*;
use crate::continuity::{FrozenSegment, Handover};
use crate::providers::antigravity::{
    antigravity_discovery_roots, brain_conversation_id, resolve_source_transcript,
    resolve_transcript,
};
use crate::providers::{AgentProvider, CodexProvider, MAX_HISTORY_LINE_BYTES, provider_for};
use multibot_proto::{ChatMessage, HandoverContext, HarnessChoice, MessageRole};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read};
use std::ops::ControlFlow;

/// The first `offset` bytes of `path` are what the chat keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TranscriptCut {
    pub path: PathBuf,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RewindPlan {
    TruncateTranscript {
        cut: TranscriptCut,
        restored_text: String,
    },
    AntigravityFork {
        conversation_id: String,
        cwd: PathBuf,
        /// `None` rewinds the first turn: the chat continues in a new, empty conversation.
        fork_after_step_index: Option<u64>,
        transcript: TranscriptCut,
        restored_text: String,
    },
    CodexRevert {
        thread_id: Option<String>,
        before_turn_id: Option<String>,
        /// Codex's own rollout for the thread, cut at the turn's `task_started` row.
        rollout: Option<TranscriptCut>,
        /// A daemon-owned mirror under `~/.multibot/codex`, which Codex never rewrites.
        mirror: Option<TranscriptCut>,
        restored_text: String,
    },
}

impl RewindPlan {
    pub(crate) fn restored_text(&self) -> &str {
        match self {
            Self::TruncateTranscript { restored_text, .. }
            | Self::AntigravityFork { restored_text, .. }
            | Self::CodexRevert { restored_text, .. } => restored_text,
        }
    }
}

/// The user message a rewind drops, and where its line starts.
struct TargetMessage {
    start: u64,
    text: String,
}

/// One Codex turn: where its `task_started` row starts and the id Codex gave it.
#[derive(Debug, PartialEq, Eq)]
struct CodexTurn {
    start: u64,
    id: Option<String>,
}

/// Checks the request and finds what to cut, without changing anything.
pub(crate) fn plan_rewind(
    home: &Path,
    session_id: &str,
    agent: AgentKind,
    source_path: &Path,
    message_id: &str,
) -> Result<RewindPlan> {
    if !agent.supports_rewind() {
        return Err(anyhow!("{} chats cannot be rewound", agent.label()));
    }
    if !is_safe_session_id(session_id) {
        return Err(anyhow!("invalid session id"));
    }
    if message_id.trim().is_empty() {
        return Err(anyhow!("no message to rewind to"));
    }
    match agent {
        AgentKind::Antigravity => plan_antigravity(home, session_id, source_path, message_id),
        AgentKind::Codex => plan_codex(home, session_id, source_path, message_id),
        _ => {
            let roots = [home.join(".claude"), home.join(".multibot")];
            let path = safe_transcript(source_path, &roots)?;
            let target = locate_user_message(agent, &path, message_id)?;
            Ok(RewindPlan::TruncateTranscript {
                cut: TranscriptCut {
                    path,
                    offset: target.start,
                },
                restored_text: target.text,
            })
        }
    }
}

fn plan_antigravity(
    home: &Path,
    session_id: &str,
    source_path: &Path,
    message_id: &str,
) -> Result<RewindPlan> {
    // The chat's message ids are offsets into the transcript history actually reads.
    let resolved = resolve_transcript(home, session_id, source_path);
    let path = safe_transcript(&resolved, &antigravity_discovery_roots(home))?;
    let target = locate_user_message(AgentKind::Antigravity, &path, message_id)?;
    let transcript = TranscriptCut {
        path: path.clone(),
        offset: target.start,
    };
    let Some(conversation) = brain_conversation_id(&path).filter(|id| safe_conversation_id(id))
    else {
        // A Multibot-hosted transcript has no native conversation to fork.
        return Ok(RewindPlan::TruncateTranscript {
            cut: transcript,
            restored_text: target.text,
        });
    };
    let mut fork = (conversation, last_planner_step(&path, target.start)?);
    if fork.1.is_none()
        && let Some(earlier) = earlier_agy_fork_point(home, session_id)?
    {
        fork = earlier;
    }
    Ok(RewindPlan::AntigravityFork {
        conversation_id: fork.0,
        cwd: agy_cwd(home, session_id, &path),
        fork_after_step_index: fork.1,
        transcript,
        restored_text: target.text,
    })
}

fn plan_codex(
    home: &Path,
    session_id: &str,
    source_path: &Path,
    message_id: &str,
) -> Result<RewindPlan> {
    let roots = crate::providers::codex::codex_discovery_roots(home);
    let path = safe_transcript(source_path, &roots)?;
    let target = locate_user_message(AgentKind::Codex, &path, message_id)?;
    let recorded_thread = MetadataStore::load(home)
        .get(session_id)
        .and_then(|entry| entry.native_session_id.clone())
        .filter(|id| is_safe_session_id(id));
    let owned = std::fs::canonicalize(home.join(".multibot"))
        .is_ok_and(|root| path.starts_with(root));
    if !owned {
        let turn = codex_turn_of(&path, target.start)?;
        let thread = recorded_thread
            .or_else(|| CodexProvider.extract_header_meta(&path).session_id_hint)
            .filter(|id| is_safe_session_id(id))
            .unwrap_or_else(|| session_id.to_string());
        return Ok(RewindPlan::CodexRevert {
            thread_id: Some(thread),
            before_turn_id: turn.id,
            rollout: Some(TranscriptCut {
                path,
                offset: turn.start,
            }),
            mirror: None,
            restored_text: target.text,
        });
    }
    let mirror = TranscriptCut {
        path: path.clone(),
        offset: target.start,
    };
    let Some(thread) = recorded_thread else {
        // No turn ever reached Codex, so the mirror is the whole chat.
        return Ok(RewindPlan::CodexRevert {
            thread_id: None,
            before_turn_id: None,
            rollout: None,
            mirror: Some(mirror),
            restored_text: target.text,
        });
    };
    // The mirror has no turn ids. The same prompt, counted the same way, finds its turn in the
    // thread's own rollout.
    let occurrence = count_user_text(&path, target.start, &target.text)?;
    let rollout = find_codex_rollout(home, &thread)
        .ok_or_else(|| anyhow!("Could not find Codex thread {thread} to rewind."))?;
    let turn = codex_turn_with_text(&rollout, &target.text, occurrence)?
        .ok_or_else(|| anyhow!("Could not find this message in Codex thread {thread}."))?;
    Ok(RewindPlan::CodexRevert {
        thread_id: Some(thread),
        before_turn_id: turn.id,
        rollout: Some(TranscriptCut {
            path: rollout,
            offset: turn.start,
        }),
        mirror: Some(mirror),
        restored_text: target.text,
    })
}

fn safe_conversation_id(id: &str) -> bool {
    is_conversation_id(id) && is_safe_session_id(id)
}

/// A transcript inside `roots`, canonicalized so the cut lands on the real file.
fn safe_transcript(path: &Path, roots: &[PathBuf]) -> Result<PathBuf> {
    if !transcript_under(path, roots) {
        return Err(anyhow!(
            "This chat's transcript is outside the folders Multibot may rewind."
        ));
    }
    std::fs::canonicalize(path).with_context(|| format!("resolving {}", path.display()))
}

/// Calls `visit` with each complete `\n`-terminated line in the first `limit` bytes of `path`
/// and the offset it starts at, holding one line in memory at a time. A line longer than the
/// history reader accepts is skipped, as the reader skips it.
fn scan_lines(
    path: &Path,
    limit: u64,
    mut visit: impl FnMut(u64, &[u8]) -> ControlFlow<()>,
) -> Result<()> {
    let file = File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut reader = BufReader::new(file.take(limit));
    let cap = MAX_HISTORY_LINE_BYTES as u64;
    let mut line = Vec::new();
    let mut offset = 0u64;
    loop {
        line.clear();
        let read = reader.by_ref().take(cap + 1).read_until(b'\n', &mut line)? as u64;
        if read == 0 {
            break;
        }
        let start = offset;
        offset += read;
        if line.last() != Some(&b'\n') {
            if read <= cap {
                // An unterminated tail is still being written.
                break;
            }
            offset += reader.skip_until(b'\n')? as u64;
            continue;
        }
        if visit(start, &line).is_break() {
            break;
        }
    }
    Ok(())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

/// The text a user message shows, without the context a harness switch wrapped around it.
fn visible_user_message(mut message: ChatMessage) -> ChatMessage {
    crate::continuity::strip_context(std::slice::from_mut(&mut message));
    message
}

/// Finds `message_id` in `path`. Only its own line is parsed: ids carry either the line's
/// offset (`codex-120`, `agy-native-120`) or text that appears in it (Claude's `uuid`).
fn locate_user_message(agent: AgentKind, path: &Path, message_id: &str) -> Result<TargetMessage> {
    let provider = provider_for(agent);
    let id_offset = message_id
        .rsplit_once('-')
        .and_then(|(_, tail)| tail.parse::<u64>().ok());
    let mut found = None;
    scan_lines(path, u64::MAX, |start, line| {
        if id_offset != Some(start) && !contains(line, message_id.as_bytes()) {
            return ControlFlow::Continue(());
        }
        match provider
            .parse_slice(line, start)
            .messages
            .into_iter()
            .find(|message| message.id == message_id)
        {
            Some(message) => {
                found = Some((start, message));
                ControlFlow::Break(())
            }
            None => ControlFlow::Continue(()),
        }
    })?;
    let (line_start, message) = found.ok_or_else(|| {
        anyhow!("That message is not in this chat's current transcript, so it cannot be rewound.")
    })?;
    if message.role != MessageRole::User {
        return Err(anyhow!("Only your own sent messages can be rewound."));
    }
    let message = visible_user_message(message);
    Ok(TargetMessage {
        start: message.source_byte_range.map_or(line_start, |(start, _)| start),
        text: message.text,
    })
}

#[derive(Deserialize)]
struct AgyRow {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    step_index: Option<u64>,
}

/// The `step_index` of the last `PLANNER_RESPONSE` in the first `limit` bytes: the turn an
/// Antigravity fork keeps.
fn last_planner_step(path: &Path, limit: u64) -> Result<Option<u64>> {
    let mut last = None;
    scan_lines(path, limit, |_, line| {
        if let Ok(row) = serde_json::from_slice::<AgyRow>(line)
            && row.kind.eq_ignore_ascii_case("PLANNER_RESPONSE")
            && row.step_index.is_some()
        {
            last = row.step_index;
        }
        ControlFlow::Continue(())
    })?;
    Ok(last)
}

/// Rewinding the first turn of an already forked chat forks the conversation it came from
/// instead, so the model keeps the turns the chat still shows.
fn earlier_agy_fork_point(home: &Path, session_id: &str) -> Result<Option<(String, Option<u64>)>> {
    let Some(handover) = crate::continuity::load(home, session_id).ok().flatten() else {
        return Ok(None);
    };
    for segment in handover.previous_segments.iter().rev() {
        if segment.agent != AgentKind::Antigravity {
            break;
        }
        let file = resolve_source_transcript(home, Path::new(&segment.source_path));
        let Some(conversation) = brain_conversation_id(&file).filter(|id| safe_conversation_id(id))
        else {
            break;
        };
        if let Some(step) = last_planner_step(&file, segment.file_end)? {
            return Ok(Some((conversation, Some(step))));
        }
    }
    Ok(None)
}

/// The absolute working directory `agy acp` needs to open the conversation.
fn agy_cwd(home: &Path, session_id: &str, transcript: &Path) -> PathBuf {
    MetadataStore::load(home)
        .get(session_id)
        .and_then(|entry| entry.cwd.clone())
        .or_else(|| provider_for(AgentKind::Antigravity).extract_header_meta(transcript).cwd)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .unwrap_or_else(|| home.to_path_buf())
}

#[derive(Deserialize)]
struct CodexRow {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    payload: Option<CodexPayload>,
}

#[derive(Deserialize)]
struct CodexPayload {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    turn_id: Option<String>,
}

enum CodexMarker {
    TurnStarted(Option<String>),
    TurnEnded,
}

fn codex_marker(line: &[u8]) -> Option<CodexMarker> {
    if !contains(line, b"task_") && !contains(line, b"turn_") {
        return None;
    }
    let row = serde_json::from_slice::<CodexRow>(line).ok()?;
    if row.kind != "event_msg" {
        return None;
    }
    let payload = row.payload?;
    match payload.kind.as_str() {
        "task_started" | "turn_started" => Some(CodexMarker::TurnStarted(
            payload.turn_id.filter(|id| !id.trim().is_empty()),
        )),
        "task_complete" | "turn_complete" | "turn_aborted" => Some(CodexMarker::TurnEnded),
        _ => None,
    }
}

/// The turn a rollout's user message at `target_start` belongs to. Without an open
/// `task_started` before it, the cut is the message itself.
fn codex_turn_of(path: &Path, target_start: u64) -> Result<CodexTurn> {
    let mut open = None;
    scan_lines(path, target_start, |start, line| {
        match codex_marker(line) {
            Some(CodexMarker::TurnStarted(id)) => open = Some(CodexTurn { start, id }),
            Some(CodexMarker::TurnEnded) => open = None,
            None => {}
        }
        ControlFlow::Continue(())
    })?;
    Ok(open.unwrap_or(CodexTurn {
        start: target_start,
        id: None,
    }))
}

/// Visible user messages on one transcript line, as the chat shows them.
fn codex_user_texts(line: &[u8], start: u64) -> Vec<String> {
    if !contains(line, b"user") {
        return Vec::new();
    }
    CodexProvider
        .parse_slice(line, start)
        .messages
        .into_iter()
        .filter(|message| message.role == MessageRole::User)
        .map(|message| visible_user_message(message).text)
        .collect()
}

/// How many turns before `limit` sent exactly `text`. Codex logs one prompt as a
/// `response_item` and again as a `user_message`; both count once.
fn count_user_text(path: &Path, limit: u64, text: &str) -> Result<usize> {
    let mut count = 0;
    let mut counted_since_reply = false;
    scan_lines(path, limit, |start, line| {
        if matches!(codex_marker(line), Some(CodexMarker::TurnStarted(_))) {
            counted_since_reply = false;
        } else if codex_user_texts(line, start).iter().any(|t| t == text) {
            if !counted_since_reply {
                count += 1;
                counted_since_reply = true;
            }
        } else if contains(line, b"assistant") || contains(line, b"agent_message") {
            counted_since_reply = false;
        }
        ControlFlow::Continue(())
    })?;
    Ok(count)
}

/// The turn holding the `occurrence`-th (from 0) prompt `text` in a Codex rollout.
fn codex_turn_with_text(path: &Path, text: &str, occurrence: usize) -> Result<Option<CodexTurn>> {
    let mut seen = 0;
    let mut current: Option<CodexTurn> = None;
    let mut counted_in_turn = false;
    let mut found = None;
    scan_lines(path, u64::MAX, |start, line| {
        match codex_marker(line) {
            Some(CodexMarker::TurnStarted(id)) => {
                current = Some(CodexTurn { start, id });
                counted_in_turn = false;
                return ControlFlow::Continue(());
            }
            Some(CodexMarker::TurnEnded) => {
                current = None;
                counted_in_turn = false;
                return ControlFlow::Continue(());
            }
            None => {}
        }
        if counted_in_turn || !codex_user_texts(line, start).iter().any(|t| t == text) {
            if current.is_none() && (contains(line, b"assistant") || contains(line, b"agent_message")) {
                counted_in_turn = false;
            }
            return ControlFlow::Continue(());
        }
        counted_in_turn = true;
        if seen == occurrence {
            found = Some(current.take().unwrap_or(CodexTurn { start, id: None }));
            return ControlFlow::Break(());
        }
        seen += 1;
        ControlFlow::Continue(())
    })?;
    Ok(found)
}

/// Codex's own `rollout-*-<thread>.jsonl` for a thread, never a Multibot mirror.
fn find_codex_rollout(home: &Path, thread: &str) -> Option<PathBuf> {
    let suffix = format!("{thread}.jsonl");
    let mirrors = home.join(".multibot");
    crate::providers::codex::codex_discovery_roots(home)
        .into_iter()
        .filter(|root| !root.starts_with(&mirrors))
        .find_map(|root| {
            walkdir::WalkDir::new(root)
                .max_depth(5)
                .into_iter()
                .filter_map(|entry| entry.ok())
                .find(|entry| {
                    entry.file_type().is_file()
                        && entry.file_name().to_str().is_some_and(|name| {
                            name.starts_with("rollout-") && name.ends_with(&suffix)
                        })
                })
                .map(|entry| entry.into_path())
        })
}

/// Replaces `path` with its first `len` bytes. The prefix is copied to a sibling temp file
/// with the same permissions and renamed over `path`, so no reader ever sees a half file.
fn truncate_atomic(path: &Path, len: u64) -> Result<()> {
    let path = std::fs::canonicalize(path).with_context(|| format!("resolving {}", path.display()))?;
    let source = File::open(&path).with_context(|| format!("reading {}", path.display()))?;
    let metadata = source.metadata()?;
    if len > metadata.len() {
        return Err(anyhow!("{} is shorter than the rewind point", path.display()));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("transcript");
    let tmp = path.with_file_name(format!(
        ".{name}.rewind.{}.{}",
        std::process::id(),
        now_ms()
    ));
    let result = (|| -> Result<()> {
        let mut out = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        std::fs::set_permissions(&tmp, metadata.permissions())?;
        let copied = std::io::copy(&mut (&source).take(len), &mut out)?;
        if copied != len {
            return Err(anyhow!("{} changed while it was being rewound", path.display()));
        }
        out.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.with_context(|| format!("rewinding {}", path.display()))
}

fn prefix_digest(path: &Path, len: u64) -> Result<[u8; 32]> {
    let mut reader = File::open(path)?.take(len);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8 * 1024];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        total += read as u64;
    }
    if total != len {
        return Err(anyhow!("{} is shorter than the rewind point", path.display()));
    }
    Ok(hasher.finalize().into())
}

/// Cuts a Codex rollout unless `thread/revert` already rewrote it: Codex either shortened the
/// file or wrote a new one, and only an untouched prefix is still ours to cut.
fn truncate_unless_rewritten(cut: &TranscriptCut, digest: &[u8; 32]) -> Result<()> {
    let len = std::fs::metadata(&cut.path)?.len();
    if len <= cut.offset || prefix_digest(&cut.path, cut.offset)? != *digest {
        return Ok(());
    }
    truncate_atomic(&cut.path, cut.offset)
}

/// Where a frozen Antigravity segment points: the `transcript.jsonl` discovery lists, which
/// `resolve_source_transcript` maps back to `transcript_full.jsonl` when that is the file read.
fn frozen_source_path(transcript: &Path) -> String {
    if transcript.file_name().and_then(|name| name.to_str()) == Some("transcript_full.jsonl") {
        let listed = transcript.with_file_name("transcript.jsonl");
        if listed.is_file() {
            return listed.to_string_lossy().into_owned();
        }
    }
    transcript.to_string_lossy().into_owned()
}

async fn blocking<T, F>(job: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(job)
        .await
        .map_err(|err| anyhow!("rewind task failed: {err}"))?
}

impl ProcessManager {
    /// `plan_rewind` off the async workers: it reads whole transcripts.
    pub(crate) async fn prepare_rewind(
        &self,
        session_id: &str,
        agent: AgentKind,
        source_path: &str,
        message_id: &str,
    ) -> Result<RewindPlan> {
        let home = self.home.clone();
        let (session_id, source_path, message_id) = (
            session_id.to_string(),
            PathBuf::from(source_path),
            message_id.to_string(),
        );
        blocking(move || plan_rewind(&home, &session_id, agent, &source_path, &message_id)).await
    }

    /// Stops the chat's turn and queue, applies `plan`, and tells the client what to show.
    pub(crate) async fn rewind_session(
        self: &Arc<Self>,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
        agent: AgentKind,
        source_path: String,
        plan: RewindPlan,
    ) {
        // `stop_session` also clears and persists the queue and publishes the empty snapshot.
        self.stop_session(&session_id).await;
        if agent == AgentKind::Claude {
            self.stop_external_claude_processes(&session_id).await;
        }
        let restored_text = plan.restored_text().to_string();
        let new_source = match self.apply_rewind(&session_id, plan).await {
            Ok(new_source) => new_source,
            Err(err) => {
                let _ = reply.send(ServerEvent::Error {
                    code: "rewind_failed".into(),
                    message: format!("{err:#}"),
                });
                return;
            }
        };
        let active_source = new_source
            .clone()
            .unwrap_or_else(|| PathBuf::from(&source_path));
        if new_source.is_some() {
            let mut session = self.summarize_now(agent, &active_source);
            session.id = session_id.clone();
            self.send_session_updated(reply, session);
        }
        let _ = reply.send(ServerEvent::SessionRewound {
            session_id: session_id.clone(),
            agent,
            source_path,
            restored_text,
            new_session_id: None,
            new_source_path: new_source.map(|path| path.to_string_lossy().into_owned()),
        });
        let home = self.home.clone();
        let sid = session_id.clone();
        let page = blocking(move || {
            crate::continuity::read_page(
                &home,
                &sid,
                agent,
                &active_source,
                None,
                Some(crate::providers::DEFAULT_HISTORY_MAX_BYTES),
                Some(200),
                None,
            )
        })
        .await;
        match page {
            Ok(page) => {
                let _ = reply.send(ServerEvent::History {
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
            Err(err) => eprintln!("multibotd: reading the rewound chat failed: {err:#}"),
        }
    }

    /// Returns the chat's new transcript when the rewind moved it.
    async fn apply_rewind(
        self: &Arc<Self>,
        session_id: &str,
        plan: RewindPlan,
    ) -> Result<Option<PathBuf>> {
        match plan {
            RewindPlan::TruncateTranscript { cut, .. } => {
                blocking(move || truncate_atomic(&cut.path, cut.offset)).await?;
                Ok(None)
            }
            RewindPlan::CodexRevert {
                thread_id,
                before_turn_id,
                rollout,
                mirror,
                ..
            } => {
                self.revert_codex(thread_id, before_turn_id, rollout, mirror)
                    .await?;
                Ok(None)
            }
            RewindPlan::AntigravityFork {
                conversation_id,
                cwd,
                fork_after_step_index,
                transcript,
                ..
            } => {
                let bin = self.resolve_agent_binary(
                    agent_binary_name(AgentKind::Antigravity).unwrap_or("agy"),
                );
                if !bin.is_file() {
                    return Err(anyhow!("Antigravity (agy) is not installed on this server"));
                }
                let forked = super::agy_acp::fork_conversation(
                    &bin,
                    &cwd,
                    &conversation_id,
                    fork_after_step_index,
                )
                .await?;
                if !safe_conversation_id(&forked) {
                    return Err(anyhow!("agy acp returned an unexpected conversation id"));
                }
                let mgr = Arc::clone(self);
                let sid = session_id.to_string();
                blocking(move || mgr.attach_forked_conversation(&sid, &transcript, &forked, &cwd))
                    .await
                    .map(Some)
            }
        }
    }

    async fn revert_codex(
        &self,
        thread_id: Option<String>,
        before_turn_id: Option<String>,
        rollout: Option<TranscriptCut>,
        mirror: Option<TranscriptCut>,
    ) -> Result<()> {
        let digest = match rollout.clone() {
            Some(cut) => Some(blocking(move || prefix_digest(&cut.path, cut.offset)).await?),
            None => None,
        };
        if let (Some(thread), Some(turn)) = (thread_id.as_deref(), before_turn_id.as_deref()) {
            let bin =
                self.resolve_agent_binary(agent_binary_name(AgentKind::Codex).unwrap_or("codex"));
            if bin.is_file()
                && let Err(err) = super::codex_app_server::revert_thread(&bin, thread, turn).await
            {
                eprintln!("multibotd: codex thread/revert failed, cutting the rollout: {err:#}");
            }
        }
        blocking(move || {
            if let (Some(cut), Some(digest)) = (rollout, digest) {
                truncate_unless_rewritten(&cut, &digest)?;
            }
            if let Some(cut) = mirror {
                truncate_atomic(&cut.path, cut.offset)?;
            }
            Ok(())
        })
        .await
    }

    /// Points the chat at the forked conversation. The old transcript up to the rewound
    /// message becomes a frozen continuity segment, so the chat still shows the turns it kept
    /// while the fork's own transcript, which starts empty, fills in after it.
    fn attach_forked_conversation(
        &self,
        session_id: &str,
        transcript: &TranscriptCut,
        forked: &str,
        cwd: &Path,
    ) -> Result<PathBuf> {
        let existing = crate::continuity::load(&self.home, session_id)?;
        let base = existing.as_ref().map_or(0, |handover| handover.previous_end);
        let meta = MetadataStore::load(&self.home)
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        let title = meta
            .title
            .clone()
            .unwrap_or_else(|| "Antigravity conversation".to_string());
        let dir = self.home.join(".multibot/history");
        std::fs::create_dir_all(&dir)?;
        let mut epoch = existing
            .as_ref()
            .map_or(1, |handover| handover.previous_segments.len() + 1);
        let source = loop {
            let candidate = dir.join(format!("{session_id}-r{epoch}.jsonl"));
            if !candidate.exists() {
                break candidate;
            }
            epoch += 1;
        };
        append_history_record(
            &source,
            &json!({
                "type": "multibot_meta",
                "session_id": session_id,
                "agent": AgentKind::Antigravity,
                "cwd": cwd.to_string_lossy(),
                "title": title,
                "conversation_id": forked,
                "created_at_ms": now_ms(),
            }),
        )?;
        let frozen = FrozenSegment {
            agent: AgentKind::Antigravity,
            source_path: frozen_source_path(&transcript.path),
            end_offset: base + transcript.offset,
            file_end: transcript.offset,
        };
        let handover = match existing.clone() {
            Some(mut handover) => {
                handover.previous_segments.push(frozen);
                handover.previous_end = base + transcript.offset;
                // The fork already holds the conversation; no handover prompt replays it.
                handover.started = true;
                handover
            }
            None => Handover {
                previous: SessionSummary {
                    id: session_id.to_string(),
                    agent: AgentKind::Antigravity,
                    title: title.clone(),
                    cwd: meta.cwd.clone(),
                    source_path: frozen.source_path.clone(),
                    ..Default::default()
                },
                previous_end: transcript.offset,
                target: HarnessChoice {
                    agent: AgentKind::Antigravity,
                    model: meta.model.clone(),
                    label: AgentKind::Antigravity.label().to_string(),
                },
                context: HandoverContext { turns: Vec::new() },
                started: true,
                previous_segments: vec![frozen],
                handover_note: None,
                is_fork: false,
            },
        };
        if let Err(err) = crate::continuity::save(&self.home, session_id, &handover) {
            let _ = std::fs::remove_file(&source);
            return Err(err);
        }
        let source_string = source.to_string_lossy().into_owned();
        let updated = MetadataStore::update(&self.home, |metadata| {
            let entry = metadata.sessions.entry(session_id.to_string()).or_default();
            entry.agent = Some(AgentKind::Antigravity);
            entry.title = entry.title.take().or_else(|| Some(title.clone()));
            entry.cwd = entry
                .cwd
                .take()
                .or_else(|| Some(cwd.to_string_lossy().into_owned()));
            entry.source_path = Some(source_string.clone());
            entry.native_session_id = Some(forked.to_string());
            entry.updated_at_ms = now_ms();
        });
        if let Err(err) = updated {
            let _ = match existing {
                Some(previous) => crate::continuity::save(&self.home, session_id, &previous),
                None => crate::continuity::remove(&self.home, session_id),
            };
            let _ = std::fs::remove_file(&source);
            return Err(err);
        }
        Ok(source)
    }
}

#[cfg(test)]
#[path = "rewind_tests.rs"]
mod tests;
