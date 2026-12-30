//! Text turns for the secondary voice call conversation.
//!
//! Runs an isolated, read-only agent turn on the host's existing authenticated CLI
//! subscription. It never touches `ProcessManager`, session queues, or `ActiveSlot`, so a
//! live chat keeps working at full speed while a voice turn is answered.
//!
//! Claude turns go through one warm `stream-json` worker kept alive during a call, so only the
//! first turn pays Claude's boot time. Codex and `MULTIBOT_VOICE_TURN_CMD` stay one-shot.

use multibot_proto::VoiceTurnImage;
use serde_json::Value;
use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use tokio::time::Instant;

/// Hard ceiling on one voice turn, long enough for a lookup across several files. The child is
/// killed when the deadline passes.
pub(crate) const VOICE_TURN_TIMEOUT: Duration = Duration::from_secs(35);
/// Longest accepted voice prompt, in bytes.
pub(crate) const VOICE_TURN_MAX_PROMPT_BYTES: usize = 32 * 1024;
/// Longest spoken reply kept in memory and sent back over the wire, in bytes.
pub(crate) const VOICE_TURN_MAX_OUTPUT_BYTES: usize = 16 * 1024;
/// Stderr kept for error messages, so a chatty failing agent cannot grow daemon RSS.
const VOICE_TURN_MAX_STDERR_BYTES: usize = 4 * 1024;
/// User-facing error when no supported voice agent exists on the host.
pub(crate) const NO_VOICE_TURN_AGENT: &str =
    "No supported voice turn agent (claude or codex) is installed on this host.";
/// Fallback needs more than this much budget left to be worth starting another agent.
const VOICE_FALLBACK_MIN_BUDGET: Duration = Duration::from_secs(1);
/// One-shot start failure text from `execute_voice_turn`.
const VOICE_START_FAILURE: &str = "Failed to start voice turn agent";
/// Case-insensitive markers for an expired or missing agent login.
const VOICE_AUTH_ERROR_MARKERS: [&str; 8] = [
    "failed to authenticate",
    "oauth",
    "not logged in",
    "please run /login",
    "authentication_error",
    "unauthorized",
    "invalid api key",
    "token expired",
];
/// A warm voice worker idle this long is killed, so an idle daemon holds no agent process.
pub(crate) const VOICE_WARM_IDLE_TTL: Duration = Duration::from_secs(90);
/// Turns one warm worker answers before it is replaced. A `stream-json` Claude process keeps the
/// whole conversation, and every voice prompt already carries its own history, so an old worker
/// would re-read every earlier prompt on each turn.
const VOICE_WARM_MAX_TURNS: u32 = 6;
/// Longest warm worker stdout line held in memory. Claude's init line is about 3 KB; longer lines
/// are skipped through their newline.
const VOICE_WARM_MAX_LINE_BYTES: usize = 256 * 1024;

/// Most screenshots accepted with one voice turn.
const VOICE_MAX_IMAGES: usize = 3;
/// Most base64 screenshot data accepted with one voice turn, in bytes.
const VOICE_MAX_IMAGE_BASE64_BYTES: usize = 4 * 1024 * 1024;

/// Built-in Claude tools a voice turn may use. Never add a tool that writes or runs commands.
const VOICE_READ_ONLY_TOOLS: &str = "Read,Grep,Glob,WebSearch,WebFetch";
const DEFAULT_VOICE_MODEL: &str = "opus";
const DEFAULT_VOICE_EFFORT: &str = "medium";

/// Where and how one voice turn runs. `model` and `effort` are always one of our own literals, so
/// a client string can never reach an agent's argument list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VoiceTurnOptions {
    cwd: PathBuf,
    model: &'static str,
    effort: &'static str,
}

impl VoiceTurnOptions {
    /// Resolves untrusted request fields. An unusable `cwd` falls back to `home`, and an unknown
    /// or missing model or effort falls back to its default.
    #[cold]
    #[inline(never)]
    pub(crate) fn resolve(
        home: &Path,
        cwd: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Self {
        Self {
            cwd: cwd
                .map(Path::new)
                .filter(|path| path.is_absolute() && path.is_dir())
                .unwrap_or(home)
                .to_path_buf(),
            model: match model {
                Some("opus") => "opus",
                Some("sonnet") => "sonnet",
                Some("haiku") => "haiku",
                _ => DEFAULT_VOICE_MODEL,
            },
            effort: match effort {
                Some("low") => "low",
                Some("medium") => "medium",
                Some("high") => "high",
                _ => DEFAULT_VOICE_EFFORT,
            },
        }
    }
}

/// Which agent answers the voice turn. The variant decides the argument list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VoiceTurnHarness {
    Claude,
    Codex,
    Custom,
}

/// A resolved voice turn command. The prompt is appended when the command is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VoiceTurnCmd {
    pub program: PathBuf,
    pub harness: VoiceTurnHarness,
    /// Arguments placed before the prompt for `VoiceTurnHarness::Custom`.
    pub custom_args: Vec<String>,
}

impl VoiceTurnCmd {
    #[cold]
    #[inline(never)]
    pub(crate) fn custom(program: impl Into<PathBuf>, custom_args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            harness: VoiceTurnHarness::Custom,
            custom_args,
        }
    }

    #[cold]
    #[inline(never)]
    fn args_for(&self, prompt: &str, options: &VoiceTurnOptions) -> Vec<String> {
        match self.harness {
            VoiceTurnHarness::Claude => {
                build_claude_voice_args(prompt, options.model, options.effort)
            }
            VoiceTurnHarness::Codex => build_codex_voice_args(prompt),
            VoiceTurnHarness::Custom => {
                let mut args = self.custom_args.clone();
                args.push(prompt.to_string());
                args
            }
        }
    }
}

/// Full argv for one Claude voice turn: print-only, no saved session, read-only tools, and no
/// CLAUDE.md, hooks, or MCP servers to load, which halves a cold turn.
#[cold]
#[inline(never)]
pub(crate) fn build_claude_voice_args(prompt: &str, model: &str, effort: &str) -> Vec<String> {
    vec![
        "--print".into(),
        "--model".into(),
        model.into(),
        "--effort".into(),
        effort.into(),
        "--no-session-persistence".into(),
        "--tools".into(),
        VOICE_READ_ONLY_TOOLS.into(),
        "--allowedTools".into(),
        VOICE_READ_ONLY_TOOLS.into(),
        "--setting-sources".into(),
        String::new(),
        "--strict-mcp-config".into(),
        "--".into(),
        prompt.into(),
    ]
}

/// Argv for the warm Claude worker: the same stripped turn, reading one JSON user message per
/// stdin line and answering with JSON lines on stdout.
#[cold]
#[inline(never)]
pub(crate) fn build_claude_warm_voice_args(model: &str, effort: &str) -> Vec<String> {
    vec![
        "--print".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--model".into(),
        model.into(),
        "--effort".into(),
        effort.into(),
        "--no-session-persistence".into(),
        "--tools".into(),
        VOICE_READ_ONLY_TOOLS.into(),
        "--allowedTools".into(),
        VOICE_READ_ONLY_TOOLS.into(),
        "--setting-sources".into(),
        String::new(),
        "--strict-mcp-config".into(),
    ]
}

/// Full argv for one Codex voice turn: one-shot exec, never waits on a git repo, plain output.
/// The sandbox flag keeps it read-only whatever the host's Codex config allows.
#[cold]
#[inline(never)]
pub(crate) fn build_codex_voice_args(prompt: &str) -> Vec<String> {
    vec![
        "exec".into(),
        "--skip-git-repo-check".into(),
        "--color".into(),
        "never".into(),
        "--sandbox".into(),
        "read-only".into(),
        prompt.into(),
    ]
}

#[cfg(test)]
fn select_voice_turn_command_in(
    home: &Path,
    override_cmd: Option<&str>,
    path_var: Option<&OsStr>,
) -> Option<VoiceTurnCmd> {
    select_voice_turn_commands_in(home, override_cmd, path_var)
        .into_iter()
        .next()
}

/// Ordered voice turn candidates for this host.
///
/// `MULTIBOT_VOICE_TURN_CMD` returns only the custom command, so an explicit override never falls
/// back silently. Otherwise installed agents appear in preference order: `claude`, then `codex`.
#[cold]
#[inline(never)]
pub(crate) fn select_voice_turn_commands(home: &Path) -> Vec<VoiceTurnCmd> {
    let override_cmd = std::env::var("MULTIBOT_VOICE_TURN_CMD").ok();
    let path_var = std::env::var_os("PATH");
    select_voice_turn_commands_in(home, override_cmd.as_deref(), path_var.as_deref())
}

#[cold]
#[inline(never)]
fn select_voice_turn_commands_in(
    home: &Path,
    override_cmd: Option<&str>,
    path_var: Option<&OsStr>,
) -> Vec<VoiceTurnCmd> {
    if let Some(spec) = override_cmd.map(str::trim).filter(|spec| !spec.is_empty()) {
        let mut parts = spec.split_whitespace();
        let Some(program) = parts.next() else {
            return Vec::new();
        };
        return vec![VoiceTurnCmd::custom(
            program,
            parts.map(str::to_string).collect(),
        )];
    }
    let mut commands = Vec::new();
    if let Some(program) = resolve_voice_binary(home, path_var, "claude") {
        commands.push(VoiceTurnCmd {
            program,
            harness: VoiceTurnHarness::Claude,
            custom_args: Vec::new(),
        });
    }
    if let Some(program) = resolve_voice_binary(home, path_var, "codex") {
        commands.push(VoiceTurnCmd {
            program,
            harness: VoiceTurnHarness::Codex,
            custom_args: Vec::new(),
        });
    }
    commands
}

#[cold]
#[inline(never)]
fn resolve_voice_binary(home: &Path, path_var: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    crate::process::resolve_binary_with_path(home, path_var, name)
}

#[cold]
#[inline(never)]
fn validate_prompt(prompt: &str) -> Result<(), String> {
    if prompt.trim().is_empty() {
        return Err("Voice turn prompt is empty.".into());
    }
    if prompt.len() > VOICE_TURN_MAX_PROMPT_BYTES {
        return Err(format!(
            "Voice turn prompt is too long ({} bytes, max {VOICE_TURN_MAX_PROMPT_BYTES}).",
            prompt.len()
        ));
    }
    Ok(())
}

/// Keeps only screenshots with an allowed type and plain base64 data, within the count and size
/// limits. `build_warm_user_message_json` relies on this to write them without escaping.
#[cold]
#[inline(never)]
fn sanitize_voice_images(images: &[VoiceTurnImage]) -> Vec<VoiceTurnImage> {
    let mut total = 0;
    let mut kept = Vec::new();
    for image in images {
        let data = image.data_base64.as_bytes();
        let allowed = matches!(
            image.media_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) && !data.is_empty()
            && total + data.len() <= VOICE_MAX_IMAGE_BASE64_BYTES
            && data
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='));
        if allowed && kept.len() < VOICE_MAX_IMAGES {
            total += data.len();
            kept.push(image.clone());
        }
    }
    kept
}

/// One `stream-json` user message, without its newline. `images` must come from
/// `sanitize_voice_images`. Their data is copied once, straight into the message, because a
/// `serde_json::Value` would hold a second copy of several megabytes.
#[cold]
#[inline(never)]
fn build_warm_user_message_json(prompt: &str, images: &[VoiceTurnImage]) -> String {
    if images.is_empty() {
        return serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": prompt },
        })
        .to_string();
    }
    let text = serde_json::json!({ "type": "text", "text": prompt }).to_string();
    let data_len: usize = images.iter().map(|image| image.data_base64.len()).sum();
    let mut message = String::with_capacity(data_len + text.len() + 128 * (images.len() + 1));
    message.push_str(r#"{"type":"user","message":{"role":"user","content":["#);
    for image in images {
        message.push_str(r#"{"type":"image","source":{"type":"base64","media_type":""#);
        message.push_str(&image.media_type);
        message.push_str(r#"","data":""#);
        message.push_str(&image.data_base64);
        message.push_str(r#""}},"#);
    }
    message.push_str(&text);
    message.push_str("]}}");
    message
}

/// The prompt for an agent that only takes text. It says so when screenshots were left out, so
/// the agent never describes a picture it did not get.
#[cold]
#[inline(never)]
fn text_only_prompt<'a>(prompt: &'a str, images: &[VoiceTurnImage]) -> Cow<'a, str> {
    if images.is_empty() {
        return Cow::Borrowed(prompt);
    }
    Cow::Owned(format!(
        "The attached screenshots mentioned below could not be delivered to you. If the user asks about them, say you cannot see them right now and never guess what they show.\n\n{prompt}"
    ))
}

/// Shortens `text` to at most `max_bytes`, never splitting a UTF-8 character.
#[cold]
#[inline(never)]
fn trim_to_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Trims, lossily decodes, and caps agent output for a bounded reply or error detail.
#[cold]
#[inline(never)]
fn sanitize_output(raw: &[u8], max_bytes: usize) -> String {
    let text = String::from_utf8_lossy(raw);
    trim_to_boundary(text.trim(), max_bytes)
        .trim_end()
        .to_string()
}

/// One line of Claude's `stream-json` output, reduced to what a voice turn needs.
#[derive(Debug, PartialEq, Eq)]
enum StreamLine {
    Result { text: String, is_error: bool },
    AssistantText(String),
    Other,
}

#[cold]
#[inline(never)]
fn parse_claude_stream_json_line(line: &str) -> StreamLine {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return StreamLine::Other;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("result") => {
            let subtype = value.get("subtype").and_then(Value::as_str).unwrap_or("");
            StreamLine::Result {
                text: value
                    .get("result")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                is_error: value
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || subtype.starts_with("error"),
            }
        }
        Some("assistant") => {
            let text: String = value
                .pointer("/message/content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect();
            if text.is_empty() {
                StreamLine::Other
            } else {
                StreamLine::AssistantText(text)
            }
        }
        _ => StreamLine::Other,
    }
}

/// Turns a finished `result` line into the spoken reply, falling back to the assistant text
/// when Claude leaves `result` empty.
#[cold]
#[inline(never)]
fn finish_stream_reply(result: &str, assistant: &str, is_error: bool) -> Result<String, String> {
    if is_error {
        let detail = sanitize_output(result.as_bytes(), VOICE_TURN_MAX_STDERR_BYTES);
        if detail.is_empty() {
            return Err("Voice turn agent reported an error.".into());
        }
        return Err(format!("Voice turn agent reported an error: {detail}"));
    }
    let source = if result.trim().is_empty() {
        assistant
    } else {
        result
    };
    let reply = sanitize_output(source.as_bytes(), VOICE_TURN_MAX_OUTPUT_BYTES);
    if reply.is_empty() {
        return Err("Voice turn agent returned an empty reply.".into());
    }
    Ok(reply)
}

#[derive(Debug, PartialEq, Eq)]
enum LineRead {
    Line,
    TooLong,
    Eof,
}

/// Reads one newline-terminated line into `buf`, holding at most `cap` bytes. A longer line is
/// consumed through its newline and reported as `TooLong` so the stream stays in sync.
#[cold]
#[inline(never)]
async fn read_capped_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<LineRead> {
    buf.clear();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if too_long {
                LineRead::TooLong
            } else if buf.is_empty() {
                LineRead::Eof
            } else {
                LineRead::Line
            });
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let take = newline.map_or(available.len(), |index| index + 1);
        if !too_long {
            if buf.len() + take > cap {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(&available[..take]);
            }
        }
        reader.consume(take);
        if newline.is_some() {
            return Ok(if too_long {
                LineRead::TooLong
            } else {
                LineRead::Line
            });
        }
    }
}

/// The program, argv, and folder a warm worker was started with. The argv carries the model and
/// effort, so a change to any of them replaces the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WarmSpec {
    program: PathBuf,
    cwd: PathBuf,
    args: Vec<String>,
}

enum TurnFailure {
    /// The worker closed its pipes before answering. It is dead and must be replaced.
    Exited,
    /// The worker answered with an error. Its process is discarded so a poisoned session is
    /// never reused.
    Reply(String),
}

/// One live `stream-json` agent process answering voice turns for one call target.
struct WarmWorker {
    spec: WarmSpec,
    target: String,
    turns: u32,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl WarmWorker {
    /// Starts a worker. `None` sends the turn down the one-shot path, which reports why the
    /// agent could not start.
    #[cold]
    #[inline(never)]
    fn spawn(spec: &WarmSpec, target: &str) -> Option<Self> {
        let mut command = tokio::process::Command::new(&spec.program);
        crate::process::platform::apply_no_window(&mut command);
        let mut child = command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Never piped: an unread stderr pipe would fill and hang the worker.
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        Some(Self {
            spec: spec.clone(),
            target: target.to_string(),
            turns: 0,
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    /// Sends one user message and reads JSON lines until its `result` line arrives.
    #[cold]
    #[inline(never)]
    async fn exchange(
        &mut self,
        prompt: &str,
        images: &[VoiceTurnImage],
    ) -> Result<String, TurnFailure> {
        let mut message = build_warm_user_message_json(prompt, images);
        message.push('\n');
        if self.stdin.write_all(message.as_bytes()).await.is_err()
            || self.stdin.flush().await.is_err()
        {
            return Err(TurnFailure::Exited);
        }
        // Screenshots can be megabytes; do not hold them while the agent thinks.
        drop(message);
        let mut assistant = String::new();
        let mut line = Vec::new();
        loop {
            match read_capped_line(&mut self.stdout, &mut line, VOICE_WARM_MAX_LINE_BYTES).await {
                Ok(LineRead::Line) => {}
                Ok(LineRead::TooLong) => continue,
                Ok(LineRead::Eof) | Err(_) => return Err(TurnFailure::Exited),
            }
            match parse_claude_stream_json_line(&String::from_utf8_lossy(&line)) {
                StreamLine::Result { text, is_error } => {
                    self.turns += 1;
                    return finish_stream_reply(&text, &assistant, is_error)
                        .map_err(TurnFailure::Reply);
                }
                StreamLine::AssistantText(text) => {
                    if assistant.len() < VOICE_TURN_MAX_OUTPUT_BYTES {
                        assistant.push_str(&text);
                    }
                }
                StreamLine::Other => {}
            }
        }
    }

    #[cold]
    #[inline(never)]
    async fn kill(mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

#[derive(Debug)]
enum WarmFailure {
    /// Another voice turn is using the warm worker right now.
    Busy,
    /// A fresh worker could not start or closed before answering.
    Unavailable,
    /// The turn ran and failed. The message is user-facing.
    Turn(String),
}

#[derive(Default)]
struct PoolState {
    worker: Option<WarmWorker>,
    /// Bumped on every finished turn, so only the newest idle timer may reap the worker.
    generation: u64,
}

/// Keeps one warm Claude voice worker for the call in progress.
///
/// The worker starts on the first voice turn, never at daemon startup, and is killed after
/// `VOICE_WARM_IDLE_TTL` without a turn and on daemon shutdown.
#[derive(Clone)]
pub(crate) struct VoiceTurnPool {
    state: Arc<Mutex<PoolState>>,
    idle_ttl: Duration,
}

impl Default for VoiceTurnPool {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            idle_ttl: VOICE_WARM_IDLE_TTL,
        }
    }
}

/// Detaches a voice turn onto its own task and initializes the warm pool only on first use,
/// keeping `voice_turn` pages and allocations off non-voice daemon runs.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_in_pool(
    slot: &mut Option<VoiceTurnPool>,
    home: &Path,
    out_tx: tokio::sync::mpsc::UnboundedSender<multibot_proto::ServerEvent>,
    request_id: String,
    target_session_id: String,
    prompt: String,
    cwd: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    images: Vec<VoiceTurnImage>,
) {
    let pool = slot.get_or_insert_with(VoiceTurnPool::default).clone();
    let home_c = home.to_path_buf();
    tokio::spawn(async move {
        // Copied here rather than before the spawn, when the request line is still in memory.
        let accepted = sanitize_voice_images(&images);
        drop(images);
        let options = VoiceTurnOptions::resolve(
            &home_c,
            cwd.as_deref(),
            model.as_deref(),
            effort.as_deref(),
        );
        let result = pool
            .run_voice_turn(&home_c, &options, &target_session_id, &prompt, &accepted)
            .await;
        let (reply, error) = match result {
            Ok(reply) => (reply, None),
            Err(message) => (String::new(), Some(message)),
        };
        let _ = out_tx.send(multibot_proto::ServerEvent::VoiceTurnReply {
            request_id,
            reply,
            error,
        });
    });
}

impl VoiceTurnPool {
    /// Runs one isolated voice turn for the call pinned to `target` and returns its plain
    /// spoken reply.
    #[cold]
    #[inline(never)]
    pub(crate) async fn run_voice_turn(
        &self,
        home: &Path,
        options: &VoiceTurnOptions,
        target: &str,
        prompt: &str,
        images: &[VoiceTurnImage],
    ) -> Result<String, String> {
        validate_prompt(prompt)?;
        let candidates = select_voice_turn_commands(home);
        if candidates.is_empty() {
            return Err(NO_VOICE_TURN_AGENT.to_string());
        }
        self.run_voice_turn_with_candidates(
            &candidates,
            options,
            target,
            prompt,
            images,
            VOICE_TURN_TIMEOUT,
        )
        .await
    }

    /// Tries candidates in order. An auth or start failure on the primary falls back to the next
    /// candidate while more than one second of the turn budget remains.
    #[cold]
    #[inline(never)]
    async fn run_voice_turn_with_candidates(
        &self,
        candidates: &[VoiceTurnCmd],
        options: &VoiceTurnOptions,
        target: &str,
        prompt: &str,
        images: &[VoiceTurnImage],
        timeout: Duration,
    ) -> Result<String, String> {
        let Some((primary, fallbacks)) = candidates.split_first() else {
            return Err(NO_VOICE_TURN_AGENT.to_string());
        };
        let started = Instant::now();
        let primary_error = match self
            .run_candidate(primary, options, target, prompt, images, timeout)
            .await
        {
            Ok(reply) => return Ok(reply),
            Err(message) => message,
        };
        let remaining = timeout.saturating_sub(started.elapsed());
        if fallbacks.is_empty()
            || remaining <= VOICE_FALLBACK_MIN_BUDGET
            || !should_fall_back(&primary_error)
        {
            return Err(primary_error);
        }
        let mut last_fallback_error = None;
        for fallback in fallbacks {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining <= VOICE_FALLBACK_MIN_BUDGET {
                break;
            }
            match self
                .run_candidate(fallback, options, target, prompt, images, remaining)
                .await
            {
                Ok(reply) => return Ok(reply),
                Err(message) => last_fallback_error = Some(message),
            }
        }
        match last_fallback_error {
            Some(fallback_error) => Err(format!(
                "{primary_error} (fallback failed: {})",
                trim_to_boundary(fallback_error.trim(), 256)
            )),
            None => Err(primary_error),
        }
    }

    #[cold]
    #[inline(never)]
    async fn run_candidate(
        &self,
        cmd: &VoiceTurnCmd,
        options: &VoiceTurnOptions,
        target: &str,
        prompt: &str,
        images: &[VoiceTurnImage],
        timeout: Duration,
    ) -> Result<String, String> {
        if cmd.harness != VoiceTurnHarness::Claude {
            let prompt = text_only_prompt(prompt, images);
            return run_voice_turn_with_command(cmd, options, &prompt, timeout).await;
        }
        let spec = WarmSpec {
            program: cmd.program.clone(),
            cwd: options.cwd.clone(),
            args: build_claude_warm_voice_args(options.model, options.effort),
        };
        let started = Instant::now();
        match self.run_warm(&spec, target, prompt, images, timeout).await {
            Ok(reply) => Ok(reply),
            Err(WarmFailure::Turn(message)) => Err(message),
            // One-shot Claude takes no images, so a turn that has some gets its own worker.
            Err(WarmFailure::Busy) if !images.is_empty() => {
                let remaining = timeout.saturating_sub(started.elapsed());
                run_unpooled(&spec, target, prompt, images, remaining).await
            }
            // A busy or broken warm worker never blocks the call: answer one-shot instead.
            Err(WarmFailure::Busy | WarmFailure::Unavailable) => {
                let remaining = timeout.saturating_sub(started.elapsed());
                let prompt = text_only_prompt(prompt, images);
                run_voice_turn_with_command(cmd, options, &prompt, remaining).await
            }
        }
    }

    #[cold]
    #[inline(never)]
    async fn run_warm(
        &self,
        spec: &WarmSpec,
        target: &str,
        prompt: &str,
        images: &[VoiceTurnImage],
        timeout: Duration,
    ) -> Result<String, WarmFailure> {
        let Ok(mut state) = self.state.try_lock() else {
            return Err(WarmFailure::Busy);
        };
        let deadline = Instant::now() + timeout;
        // The worker leaves the pool for the turn and returns only after a complete answer, so
        // a timed-out or cancelled turn can never leave a half-read stream behind.
        let mut worker = match state.worker.take() {
            Some(worker) if worker.spec == *spec && worker.target == target => Some(worker),
            Some(stale) => {
                stale.kill().await;
                None
            }
            None => None,
        };
        loop {
            let reused = worker.is_some();
            let mut current = match worker.take() {
                Some(current) => current,
                None => WarmWorker::spawn(spec, target).ok_or(WarmFailure::Unavailable)?,
            };
            match tokio::time::timeout_at(deadline, current.exchange(prompt, images)).await {
                Ok(Ok(reply)) => {
                    self.keep(&mut state, current).await;
                    return Ok(reply);
                }
                Ok(Err(TurnFailure::Reply(message))) => {
                    current.kill().await;
                    return Err(WarmFailure::Turn(message));
                }
                Ok(Err(TurnFailure::Exited)) => {
                    current.kill().await;
                    if !reused {
                        return Err(WarmFailure::Unavailable);
                    }
                }
                Err(_) => {
                    current.kill().await;
                    return Err(WarmFailure::Turn(format!(
                        "Voice turn timed out after {} seconds.",
                        timeout.as_secs()
                    )));
                }
            }
        }
    }

    /// Returns the worker to the pool, replacing it once it has answered
    /// `VOICE_WARM_MAX_TURNS`, and arms the idle timer.
    #[cold]
    #[inline(never)]
    async fn keep(&self, state: &mut PoolState, worker: WarmWorker) {
        state.worker = if worker.turns >= VOICE_WARM_MAX_TURNS {
            let (spec, target) = (worker.spec.clone(), worker.target.clone());
            worker.kill().await;
            // Booting the replacement now keeps the next turn warm.
            WarmWorker::spawn(&spec, &target)
        } else {
            Some(worker)
        };
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        let pool = Arc::clone(&self.state);
        let idle_ttl = self.idle_ttl;
        tokio::spawn(async move {
            tokio::time::sleep(idle_ttl).await;
            let mut state = pool.lock().await;
            if state.generation == generation
                && let Some(worker) = state.worker.take()
            {
                worker.kill().await;
            }
        });
    }

    /// Kills the idle warm worker. A turn still running owns its worker, which is killed when
    /// the runtime drops that task.
    pub(crate) async fn shutdown(&self) {
        if let Ok(mut state) = self.state.try_lock() {
            state.generation = state.generation.wrapping_add(1);
            if let Some(worker) = state.worker.take() {
                worker.kill().await;
            }
        }
    }

    #[cfg(all(test, unix))]
    fn with_idle_ttl(idle_ttl: Duration) -> Self {
        Self {
            state: Arc::default(),
            idle_ttl,
        }
    }

    #[cfg(all(test, unix))]
    async fn warm_pid(&self) -> Option<u32> {
        let state = self.state.lock().await;
        state.worker.as_ref().and_then(|worker| worker.child.id())
    }
}

/// Answers one turn on a worker of its own, killed right after, while the pooled one is busy.
#[cold]
#[inline(never)]
async fn run_unpooled(
    spec: &WarmSpec,
    target: &str,
    prompt: &str,
    images: &[VoiceTurnImage],
    timeout: Duration,
) -> Result<String, String> {
    let Some(mut worker) = WarmWorker::spawn(spec, target) else {
        return Err(format!("{VOICE_START_FAILURE} {}.", spec.program.display()));
    };
    let outcome = tokio::time::timeout(timeout, worker.exchange(prompt, images)).await;
    worker.kill().await;
    match outcome {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(TurnFailure::Reply(message))) => Err(message),
        Ok(Err(TurnFailure::Exited)) => Err("Voice turn agent closed before answering.".into()),
        Err(_) => Err(format!(
            "Voice turn timed out after {} seconds.",
            timeout.as_secs()
        )),
    }
}

#[cold]
#[inline(never)]
fn should_fall_back(message: &str) -> bool {
    if message.contains(VOICE_START_FAILURE) {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    VOICE_AUTH_ERROR_MARKERS
        .iter()
        .any(|marker| lower.contains(*marker))
}

#[cold]
#[inline(never)]
async fn run_voice_turn_with_command(
    cmd: &VoiceTurnCmd,
    options: &VoiceTurnOptions,
    prompt: &str,
    timeout: Duration,
) -> Result<String, String> {
    match tokio::time::timeout(timeout, execute_voice_turn(cmd, options, prompt)).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "Voice turn timed out after {} seconds.",
            timeout.as_secs()
        )),
    }
}

#[cold]
#[inline(never)]
async fn execute_voice_turn(
    cmd: &VoiceTurnCmd,
    options: &VoiceTurnOptions,
    prompt: &str,
) -> Result<String, String> {
    let mut command = tokio::process::Command::new(&cmd.program);
    crate::process::platform::apply_no_window(&mut command);
    command
        .args(cmd.args_for(prompt, options))
        .current_dir(&options.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|err| {
        format!(
            "Failed to start voice turn agent {}: {err}",
            cmd.program.display()
        )
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (stdout, stderr) = tokio::join!(
        read_capped(stdout, VOICE_TURN_MAX_OUTPUT_BYTES),
        read_capped(stderr, VOICE_TURN_MAX_STDERR_BYTES)
    );
    let stdout = stdout.map_err(|err| format!("Failed to read voice turn output: {err}"))?;
    let stderr = stderr.map_err(|err| format!("Failed to read voice turn error output: {err}"))?;
    let status = child
        .wait()
        .await
        .map_err(|err| format!("Failed to wait for voice turn agent: {err}"))?;
    if !status.success() {
        let mut detail = sanitize_output(&stderr, VOICE_TURN_MAX_STDERR_BYTES);
        if detail.is_empty() {
            detail = sanitize_output(&stdout, VOICE_TURN_MAX_STDERR_BYTES);
        }
        if detail.is_empty() {
            return Err(format!("Voice turn agent exited with {status}."));
        }
        return Err(format!("Voice turn agent exited with {status}: {detail}"));
    }
    let reply = sanitize_output(&stdout, VOICE_TURN_MAX_OUTPUT_BYTES);
    if reply.is_empty() {
        return Err("Voice turn agent returned an empty reply.".into());
    }
    Ok(reply)
}

/// Reads at most `limit` bytes into memory and discards the rest so the child never blocks on a
/// full pipe. Keeps daemon RSS bounded even when an agent streams a huge transcript.
#[cold]
#[inline(never)]
async fn read_capped<R: AsyncRead + Unpin>(
    reader: Option<R>,
    limit: usize,
) -> std::io::Result<Vec<u8>> {
    let Some(reader) = reader else {
        return Ok(Vec::new());
    };
    let mut buf = Vec::new();
    let mut limited = reader.take(limit as u64);
    limited.read_to_end(&mut buf).await?;
    let mut rest = limited.into_inner();
    tokio::io::copy(&mut rest, &mut tokio::io::sink()).await?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "multibot-voice-turn-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn default_options() -> VoiceTurnOptions {
        VoiceTurnOptions::resolve(&std::env::temp_dir(), None, None, None)
    }

    #[test]
    fn options_allowlist_model_and_effort_and_fall_back_to_opus_medium() {
        let home = temp_home("options");
        let resolve = |model, effort| {
            let options = VoiceTurnOptions::resolve(&home, None, model, effort);
            (options.model, options.effort)
        };
        assert_eq!(resolve(None, None), ("opus", "medium"));
        assert_eq!(resolve(Some("sonnet"), Some("low")), ("sonnet", "low"));
        assert_eq!(resolve(Some("haiku"), Some("high")), ("haiku", "high"));
        for bad in ["", "OPUS", "opus --tools Bash", "--dangerously-skip-permissions", "max"] {
            assert_eq!(resolve(Some(bad), Some(bad)), ("opus", "medium"), "{bad}");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn options_use_only_an_existing_absolute_folder_and_fall_back_to_home() {
        let home = temp_home("options-cwd");
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let file = home.join("file");
        std::fs::write(&file, "x").unwrap();
        let resolve = |cwd: Option<&str>| VoiceTurnOptions::resolve(&home, cwd, None, None).cwd;
        assert_eq!(resolve(project.to_str()), project);
        assert_eq!(resolve(None), home);
        assert_eq!(resolve(Some("")), home);
        assert_eq!(resolve(Some(".")), home);
        assert_eq!(resolve(file.to_str()), home);
        assert_eq!(resolve(home.join("missing").to_str()), home);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn validate_prompt_rejects_empty_and_oversized_prompts() {
        assert!(validate_prompt("   \n\t ").is_err());
        assert!(validate_prompt("").is_err());
        let oversized = "a".repeat(VOICE_TURN_MAX_PROMPT_BYTES + 1);
        let err = validate_prompt(&oversized).unwrap_err();
        assert!(err.contains("too long"), "{err}");
        let at_limit = "a".repeat(VOICE_TURN_MAX_PROMPT_BYTES);
        assert!(validate_prompt(&at_limit).is_ok());
        assert!(validate_prompt("Is option two ready?").is_ok());
    }

    #[test]
    fn claude_args_are_print_only_read_only_opus_without_session() {
        let args = build_claude_voice_args("hello there", "opus", "medium");
        let has_pair = |flag: &str, value: &str| {
            args.windows(2)
                .any(|pair| pair[0] == flag && pair[1] == value)
        };
        assert!(args.contains(&"--print".to_string()));
        assert!(has_pair("--model", "opus"));
        assert!(has_pair("--effort", "medium"));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(has_pair("--tools", "Read,Grep,Glob,WebSearch,WebFetch"));
        assert!(has_pair("--allowedTools", "Read,Grep,Glob,WebSearch,WebFetch"));
        assert!(has_pair("--setting-sources", ""));
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        for forbidden in ["Bash", "Write", "Edit", "NotebookEdit"] {
            assert!(!VOICE_READ_ONLY_TOOLS.contains(forbidden));
        }
        assert_eq!(args.last().map(String::as_str), Some("hello there"));
        let separator = args
            .iter()
            .position(|arg| arg == "--")
            .expect("-- separator present");
        assert_eq!(
            args[separator - 3..=separator + 1],
            ["--setting-sources", "", "--strict-mcp-config", "--", "hello there"]
        );
    }

    #[test]
    fn warm_claude_args_stream_json_both_ways_with_read_only_tools() {
        let args = build_claude_warm_voice_args("opus", "medium");
        let has_pair = |flag: &str, value: &str| {
            args.windows(2)
                .any(|pair| pair[0] == flag && pair[1] == value)
        };
        assert!(args.contains(&"--print".to_string()));
        assert!(has_pair("--input-format", "stream-json"));
        assert!(has_pair("--output-format", "stream-json"));
        assert!(args.contains(&"--verbose".to_string()));
        assert!(has_pair("--model", "opus"));
        assert!(has_pair("--effort", "medium"));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(has_pair("--tools", "Read,Grep,Glob,WebSearch,WebFetch"));
        assert!(has_pair("--allowedTools", "Read,Grep,Glob,WebSearch,WebFetch"));
        assert!(has_pair("--setting-sources", ""));
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        for forbidden in ["Bash", "Write", "Edit", "NotebookEdit"] {
            assert!(!VOICE_READ_ONLY_TOOLS.contains(forbidden));
        }
        assert!(!args.contains(&"--".to_string()));
    }

    #[test]
    fn stream_json_lines_yield_result_assistant_text_and_errors() {
        assert_eq!(
            parse_claude_stream_json_line(
                r#"{"type":"result","subtype":"success","is_error":false,"result":"All set."}"#
            ),
            StreamLine::Result {
                text: "All set.".into(),
                is_error: false
            }
        );
        assert_eq!(
            parse_claude_stream_json_line(
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello "},{"type":"tool_use","name":"x"},{"type":"text","text":"there"}]}}"#
            ),
            StreamLine::AssistantText("Hello there".into())
        );
        assert_eq!(
            parse_claude_stream_json_line(
                r#"{"type":"result","subtype":"success","is_error":true,"result":"API overloaded"}"#
            ),
            StreamLine::Result {
                text: "API overloaded".into(),
                is_error: true
            }
        );
        assert_eq!(
            parse_claude_stream_json_line(r#"{"type":"result","subtype":"error_during_execution"}"#),
            StreamLine::Result {
                text: String::new(),
                is_error: true
            }
        );
        for ignored in [
            r#"{"type":"system","subtype":"init","tools":[]}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta"}}"#,
            r#"{"type":"rate_limit_event"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hm"}]}}"#,
            "not json at all",
            "",
        ] {
            assert_eq!(parse_claude_stream_json_line(ignored), StreamLine::Other);
        }
    }

    #[test]
    fn stream_reply_prefers_result_then_assistant_text_and_reports_errors() {
        assert_eq!(
            finish_stream_reply("  Done.  ", "ignored", false).unwrap(),
            "Done."
        );
        assert_eq!(
            finish_stream_reply("", " From blocks. ", false).unwrap(),
            "From blocks."
        );
        let err = finish_stream_reply("", "  ", false).unwrap_err();
        assert!(err.contains("empty reply"), "{err}");
        let err = finish_stream_reply("API overloaded", "partial", true).unwrap_err();
        assert!(err.contains("API overloaded"), "{err}");
        let err = finish_stream_reply("", "", true).unwrap_err();
        assert!(err.contains("reported an error"), "{err}");
    }

    #[tokio::test]
    async fn capped_line_reader_skips_overlong_lines_and_keeps_sync() {
        let input = format!("short\n{}\nnext\ntail", "x".repeat(64));
        let mut reader = BufReader::with_capacity(8, input.as_bytes());
        let mut buf = Vec::new();
        assert_eq!(
            read_capped_line(&mut reader, &mut buf, 16).await.unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"short\n");
        assert_eq!(
            read_capped_line(&mut reader, &mut buf, 16).await.unwrap(),
            LineRead::TooLong
        );
        assert!(buf.is_empty());
        assert_eq!(
            read_capped_line(&mut reader, &mut buf, 16).await.unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"next\n");
        assert_eq!(
            read_capped_line(&mut reader, &mut buf, 16).await.unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"tail");
        assert_eq!(
            read_capped_line(&mut reader, &mut buf, 16).await.unwrap(),
            LineRead::Eof
        );
    }

    #[test]
    fn claude_args_keep_the_prompt_after_the_separator_for_leading_dashes_and_spaces() {
        for prompt in ["--tools evil", "   spaced  ", "-x"] {
            let args = build_claude_voice_args(prompt, "opus", "medium");
            let separator = args
                .iter()
                .position(|arg| arg == "--")
                .expect("-- separator present");
            assert_eq!(
                args[separator - 3..=separator],
                ["--setting-sources", "", "--strict-mcp-config", "--"]
            );
            assert_eq!(args[separator + 1], prompt);
            assert_eq!(args.len(), separator + 2);
        }
    }

    #[test]
    fn codex_args_run_one_shot_without_git_check_or_color() {
        let args = build_codex_voice_args("hello there");
        assert_eq!(args.first().map(String::as_str), Some("exec"));
        assert!(args.contains(&"--skip-git-repo-check".to_string()));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--color" && pair[1] == "never"));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--sandbox" && pair[1] == "read-only"));
        assert_eq!(args.last().map(String::as_str), Some("hello there"));
    }

    #[test]
    fn voice_turn_candidates_order_claude_then_codex_and_override_wins() {
        let home = temp_home("commands");
        let no_path = std::ffi::OsStr::new("");
        assert!(select_voice_turn_commands_in(&home, None, Some(no_path)).is_empty());

        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        let codex = home.join(".local/bin/codex");
        std::fs::write(&codex, "fake").unwrap();
        let only_codex = select_voice_turn_commands_in(&home, None, Some(no_path));
        assert_eq!(only_codex.len(), 1);
        assert_eq!(only_codex[0].harness, VoiceTurnHarness::Codex);
        assert_eq!(only_codex[0].program, codex);

        let claude = home.join(".local/bin/claude");
        std::fs::write(&claude, "fake").unwrap();
        let both = select_voice_turn_commands_in(&home, None, Some(no_path));
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].harness, VoiceTurnHarness::Claude);
        assert_eq!(both[0].program, claude);
        assert_eq!(both[1].harness, VoiceTurnHarness::Codex);
        assert_eq!(both[1].program, codex);

        std::fs::remove_file(&codex).unwrap();
        let only_claude = select_voice_turn_commands_in(&home, None, Some(no_path));
        assert_eq!(only_claude.len(), 1);
        assert_eq!(only_claude[0].harness, VoiceTurnHarness::Claude);
        assert_eq!(only_claude[0].program, claude);

        std::fs::write(&codex, "fake").unwrap();
        let overridden = select_voice_turn_commands_in(
            &home,
            Some("  /usr/local/bin/fast-voice --flag  "),
            Some(no_path),
        );
        assert_eq!(overridden.len(), 1);
        assert_eq!(overridden[0].harness, VoiceTurnHarness::Custom);
        assert_eq!(
            overridden[0].program,
            PathBuf::from("/usr/local/bin/fast-voice")
        );
        assert_eq!(
            overridden[0].args_for("ping", &default_options()),
            vec!["--flag".to_string(), "ping".to_string()]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn override_command_wins_over_installed_agents() {
        let home = temp_home("override");
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::write(home.join(".local/bin/claude"), "fake").unwrap();
        let selected = select_voice_turn_command_in(
            &home,
            Some("  /usr/local/bin/fast-voice --flag  "),
            Some(std::ffi::OsStr::new("")),
        )
        .unwrap();
        assert_eq!(selected.program, PathBuf::from("/usr/local/bin/fast-voice"));
        assert_eq!(selected.harness, VoiceTurnHarness::Custom);
        assert_eq!(
            selected.args_for("ping", &default_options()),
            vec!["--flag".to_string(), "ping".to_string()]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn prefers_claude_then_codex_then_none() {
        let home = temp_home("select");
        let no_path = std::ffi::OsStr::new("");
        assert!(select_voice_turn_command_in(&home, None, Some(no_path)).is_none());

        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        let codex = home.join(".local/bin/codex");
        std::fs::write(&codex, "fake").unwrap();
        let picked = select_voice_turn_command_in(&home, None, Some(no_path)).unwrap();
        assert_eq!(picked.harness, VoiceTurnHarness::Codex);
        assert_eq!(picked.program, codex);

        let claude = home.join(".local/bin/claude");
        std::fs::write(&claude, "fake").unwrap();
        let picked = select_voice_turn_command_in(&home, None, Some(no_path)).unwrap();
        assert_eq!(picked.harness, VoiceTurnHarness::Claude);
        assert_eq!(picked.program, claude);

        let path_bin = home.join("path-bin");
        std::fs::create_dir_all(&path_bin).unwrap();
        let on_path = path_bin.join("codex");
        std::fs::write(&on_path, "fake").unwrap();
        std::fs::remove_file(home.join(".local/bin/codex")).unwrap();
        std::fs::remove_file(&claude).unwrap();
        let picked =
            select_voice_turn_command_in(&home, None, Some(path_bin.as_os_str())).unwrap();
        assert_eq!(picked.harness, VoiceTurnHarness::Codex);
        assert_eq!(picked.program, on_path);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn output_truncation_keeps_utf8_boundaries_and_trims() {
        assert_eq!(trim_to_boundary("hello", 10), "hello");
        let text = "abécd";
        assert_eq!(trim_to_boundary(text, 3), "ab");
        assert_eq!(trim_to_boundary(text, 4), "abé");
        let cleaned = sanitize_output(b"  \n All set, option two is sent. \r\n", 1024);
        assert_eq!(cleaned, "All set, option two is sent.");
        let huge = format!("  {}  ", "é".repeat(VOICE_TURN_MAX_OUTPUT_BYTES));
        let capped = sanitize_output(huge.as_bytes(), VOICE_TURN_MAX_OUTPUT_BYTES);
        assert!(capped.len() <= VOICE_TURN_MAX_OUTPUT_BYTES);
        assert!(capped.is_char_boundary(capped.len()));
        assert!(!capped.ends_with(' '));
        assert!(capped.chars().all(|c| c == 'é'));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_voice_turn_with_command_succeeds_and_caps_output() {
        let cmd = VoiceTurnCmd::custom(
            "/bin/sh",
            vec![
                "-c".into(),
                "printf '  All set, option two is sent.  '".into(),
            ],
        );
        let reply = run_voice_turn_with_command(&cmd, &default_options(), "ignored", Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(reply, "All set, option two is sent.");

        let noisy = VoiceTurnCmd::custom(
            "/bin/sh",
            vec!["-c".into(), "yes 'voice turn output line' | head -c 200000".into()],
        );
        let reply = run_voice_turn_with_command(&noisy, &default_options(), "ignored", Duration::from_secs(5))
            .await
            .unwrap();
        assert!(reply.len() <= VOICE_TURN_MAX_OUTPUT_BYTES);
        assert!(!reply.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_voice_turn_with_command_reports_non_zero_exit() {
        let cmd = VoiceTurnCmd::custom(
            "/bin/sh",
            vec!["-c".into(), "printf 'model unavailable' >&2; exit 3".into()],
        );
        let err = run_voice_turn_with_command(&cmd, &default_options(), "ignored", Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(err.contains("model unavailable"), "{err}");
        assert!(err.contains("3"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_voice_turn_with_command_deadline_kills_child() {
        let cmd = VoiceTurnCmd::custom("/bin/sh", vec!["-c".into(), "sleep 5".into()]);
        let started = std::time::Instant::now();
        let err = run_voice_turn_with_command(&cmd, &default_options(), "ignored", Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test]
    async fn run_voice_turn_errors_when_no_agent_is_installed() {
        let home = temp_home("no-agent");
        let err = run_voice_turn_with_command(
            &VoiceTurnCmd {
                program: home.join("missing-agent"),
                harness: VoiceTurnHarness::Claude,
                custom_args: Vec::new(),
            },
            &default_options(),
            "hello",
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
        assert!(err.contains("Failed to start voice turn agent"), "{err}");
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A fake `stream-json` agent: answers every stdin line with an init line, an assistant
    /// line, and a result line naming its own PID. `$1` is the number of turns it answers
    /// before exiting (0 = forever).
    #[cfg(unix)]
    fn mock_warm_spec(turns_before_exit: u32) -> WarmSpec {
        const SCRIPT: &str = r#"answered=0
while IFS= read -r line; do
  printf '%s\n' '{"type":"system","subtype":"init","tools":[]}'
  printf '{"type":"assistant","message":{"content":[{"type":"text","text":"pid %s"}]}}\n' "$$"
  printf '{"type":"result","subtype":"success","is_error":false,"result":"pid %s"}\n' "$$"
  answered=$((answered + 1))
  if [ "$1" -gt 0 ] && [ "$answered" -ge "$1" ]; then exit 0; fi
done"#;
        WarmSpec {
            program: PathBuf::from("/bin/sh"),
            cwd: std::env::temp_dir(),
            args: vec![
                "-c".into(),
                SCRIPT.into(),
                "mock-claude".into(),
                turns_before_exit.to_string(),
            ],
        }
    }

    #[cfg(unix)]
    async fn warm_turn(pool: &VoiceTurnPool, spec: &WarmSpec, prompt: &str) -> String {
        match pool
            .run_warm(spec, "s1", prompt, &[], Duration::from_secs(5))
            .await
        {
            Ok(reply) => reply,
            Err(WarmFailure::Turn(message)) => panic!("turn failed: {message}"),
            Err(WarmFailure::Busy) => panic!("pool was busy"),
            Err(WarmFailure::Unavailable) => panic!("worker unavailable"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_reuses_one_child_across_turns() {
        let pool = VoiceTurnPool::default();
        let spec = mock_warm_spec(0);
        assert_eq!(pool.warm_pid().await, None, "nothing spawns before a turn");
        let first = warm_turn(&pool, &spec, "Is option two ready?").await;
        let pid = pool.warm_pid().await.expect("warm worker kept after a turn");
        assert_eq!(first, format!("pid {pid}"));
        let second = warm_turn(&pool, &spec, "And option three?").await;
        assert_eq!(second, first, "second turn must reuse the same child");
        assert_eq!(pool.warm_pid().await, Some(pid));
        pool.shutdown().await;
        assert_eq!(pool.warm_pid().await, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_respawns_when_the_child_exits_unexpectedly() {
        let pool = VoiceTurnPool::default();
        let spec = mock_warm_spec(1);
        let first = warm_turn(&pool, &spec, "first").await;
        // The child answered once and exited; the pool still holds its dead handle.
        let second = warm_turn(&pool, &spec, "second").await;
        assert!(second.starts_with("pid "), "{second}");
        assert_ne!(second, first, "a dead child must be replaced by a fresh one");
        pool.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_replaces_the_child_for_a_new_target_and_after_max_turns() {
        let pool = VoiceTurnPool::default();
        let spec = mock_warm_spec(0);
        let first = warm_turn(&pool, &spec, "hello").await;
        let other = pool
            .run_warm(&spec, "s2", "hello", &[], Duration::from_secs(5))
            .await
            .expect("turn for a new target");
        assert_ne!(other, first, "a new call target gets a fresh conversation");

        let pid = pool.warm_pid().await.expect("worker for s2");
        for _ in 1..VOICE_WARM_MAX_TURNS {
            let _ = pool
                .run_warm(&spec, "s2", "again", &[], Duration::from_secs(5))
                .await
                .expect("turn");
        }
        let replacement = pool.warm_pid().await.expect("replacement booted right away");
        assert_ne!(replacement, pid);
        pool.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_recycles_the_child_when_folder_model_or_effort_changes() {
        let home = temp_home("recycle").canonicalize().unwrap();
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let program = home.join("claude");
        write_fake_script(
            &program,
            r#"while IFS= read -r line; do
  printf '{"type":"result","subtype":"success","is_error":false,"result":"%s in %s"}\n' "$$" "$(pwd -P)"
done"#,
        );
        let claude = [VoiceTurnCmd {
            program,
            harness: VoiceTurnHarness::Claude,
            custom_args: Vec::new(),
        }];
        let pool = VoiceTurnPool::default();
        let project_str = project.to_str();
        let mut previous = String::new();
        for (cwd, model, effort, folder) in [
            (None, "opus", "medium", &home),
            (project_str, "opus", "medium", &project),
            (project_str, "sonnet", "medium", &project),
            (project_str, "sonnet", "low", &project),
        ] {
            let options = VoiceTurnOptions::resolve(&home, cwd, Some(model), Some(effort));
            let mut replies = Vec::new();
            for _ in 0..2 {
                let reply = pool
                    .run_voice_turn_with_candidates(
                        &claude,
                        &options,
                        "s1",
                        "hello",
                        &[],
                        Duration::from_secs(5),
                    )
                    .await
                    .unwrap();
                replies.push(reply);
            }
            let pid = pool.warm_pid().await.expect("warm worker kept");
            assert_eq!(replies[0], format!("{pid} in {}", folder.display()));
            assert_eq!(replies[1], replies[0], "same options reuse the child");
            assert_ne!(replies[0], previous, "changed options replace the child");
            previous = replies.swap_remove(0);
        }
        pool.shutdown().await;
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_reaps_the_child_after_idle_ttl() {
        let pool = VoiceTurnPool::with_idle_ttl(Duration::from_millis(100));
        let spec = mock_warm_spec(0);
        let _ = warm_turn(&pool, &spec, "hello").await;
        assert!(pool.warm_pid().await.is_some());
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(pool.warm_pid().await, None, "idle worker must be reaped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_times_out_and_drops_a_silent_child() {
        let pool = VoiceTurnPool::default();
        let spec = WarmSpec {
            program: PathBuf::from("/bin/sh"),
            cwd: std::env::temp_dir(),
            args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
        };
        let started = std::time::Instant::now();
        let Err(WarmFailure::Turn(err)) = pool
            .run_warm(&spec, "s1", "hello", &[], Duration::from_millis(200))
            .await
        else {
            panic!("a silent worker must time out");
        };
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(pool.warm_pid().await, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_evicts_the_child_after_an_agent_error() {
        let pool = VoiceTurnPool::default();
        let spec = WarmSpec {
            program: PathBuf::from("/bin/sh"),
            cwd: std::env::temp_dir(),
            args: vec![
                "-c".into(),
                r#"while IFS= read -r line; do printf '%s\n' '{"type":"result","subtype":"success","is_error":true,"result":"Failed to authenticate: OAuth session expired and could not be refreshed"}'; done"#.into(),
            ],
        };
        let Err(WarmFailure::Turn(err)) = pool
            .run_warm(&spec, "s1", "hello", &[], Duration::from_secs(5))
            .await
        else {
            panic!("is_error must surface as a turn error");
        };
        assert!(err.contains("Failed to authenticate"), "{err}");
        assert_eq!(
            pool.warm_pid().await,
            None,
            "a failed warm worker must be evicted, not kept"
        );
        pool.shutdown().await;
    }

    #[cfg(unix)]
    fn write_fake_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[cfg(unix)]
    fn fake_claude_warm_cmd(path: &Path, result: &str, is_error: bool) -> VoiceTurnCmd {
        let line = serde_json::json!({
            "type": "result",
            "subtype": "success",
            "is_error": is_error,
            "result": result,
        })
        .to_string();
        write_fake_script(
            path,
            &format!("while IFS= read -r line; do\n  printf '%s\\n' '{line}'\ndone"),
        );
        VoiceTurnCmd {
            program: path.to_path_buf(),
            harness: VoiceTurnHarness::Claude,
            custom_args: Vec::new(),
        }
    }

    #[cfg(unix)]
    fn fake_codex_cmd(path: &Path, reply: &str) -> VoiceTurnCmd {
        write_fake_script(path, &format!("printf '%s\\n' '{reply}'"));
        VoiceTurnCmd {
            program: path.to_path_buf(),
            harness: VoiceTurnHarness::Codex,
            custom_args: Vec::new(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn voice_turn_falls_back_to_codex_when_claude_auth_expires() {
        let home = temp_home("fallback-auth");
        let claude = fake_claude_warm_cmd(
            &home.join("claude"),
            "Failed to authenticate: OAuth session expired and could not be refreshed",
            true,
        );
        let codex = fake_codex_cmd(&home.join("codex"), "Fallback answer");
        let pool = VoiceTurnPool::default();
        let reply = pool
            .run_voice_turn_with_candidates(
                &[claude, codex],
                &default_options(),
                "s1",
                "hello",
                &[],
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(reply, "Fallback answer");
        assert_eq!(
            pool.warm_pid().await,
            None,
            "failed warm worker must be evicted"
        );
        pool.shutdown().await;
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn voice_turn_falls_back_when_primary_cannot_start() {
        let home = temp_home("fallback-start");
        let missing = VoiceTurnCmd {
            program: home.join("missing-claude"),
            harness: VoiceTurnHarness::Claude,
            custom_args: Vec::new(),
        };
        let codex = fake_codex_cmd(&home.join("codex"), "Fallback answer");
        let pool = VoiceTurnPool::default();
        let reply = pool
            .run_voice_turn_with_candidates(
                &[missing, codex],
                &default_options(),
                "s1",
                "hello",
                &[],
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(reply, "Fallback answer");
        pool.shutdown().await;
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn voice_turn_keeps_error_on_non_auth_failure_or_without_fallback() {
        let home = temp_home("no-fallback");
        let pool = VoiceTurnPool::default();
        let overloaded = fake_claude_warm_cmd(&home.join("claude"), "API overloaded", true);
        let codex = fake_codex_cmd(&home.join("codex"), "Fallback answer");
        let err = pool
            .run_voice_turn_with_candidates(
                &[overloaded, codex],
                &default_options(),
                "s1",
                "hello",
                &[],
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        assert!(err.contains("API overloaded"), "{err}");
        assert!(!err.contains("Fallback answer"), "{err}");
        assert_eq!(pool.warm_pid().await, None);

        let auth_failure = fake_claude_warm_cmd(
            &home.join("claude-auth"),
            "Failed to authenticate: OAuth session expired and could not be refreshed",
            true,
        );
        let err = pool
            .run_voice_turn_with_candidates(
                &[auth_failure],
                &default_options(),
                "s1",
                "hello",
                &[],
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        assert!(err.contains("Failed to authenticate"), "{err}");
        assert_eq!(pool.warm_pid().await, None);

        let missing = VoiceTurnCmd {
            program: home.join("missing-claude"),
            harness: VoiceTurnHarness::Claude,
            custom_args: Vec::new(),
        };
        let err = pool
            .run_voice_turn_with_candidates(
                &[missing],
                &default_options(),
                "s1",
                "hello",
                &[],
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        assert!(err.contains("Failed to start voice turn agent"), "{err}");
        assert_eq!(pool.warm_pid().await, None);
        pool.shutdown().await;
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn warm_pool_is_unavailable_when_the_agent_cannot_start_or_is_busy() {
        let pool = VoiceTurnPool::default();
        let missing = WarmSpec {
            program: PathBuf::from("/nonexistent/multibot-voice-agent"),
            cwd: std::env::temp_dir(),
            args: Vec::new(),
        };
        assert!(matches!(
            pool.run_warm(&missing, "s1", "hello", &[], Duration::from_secs(1))
                .await,
            Err(WarmFailure::Unavailable)
        ));
        let quits = WarmSpec {
            program: PathBuf::from("/bin/sh"),
            cwd: std::env::temp_dir(),
            args: vec!["-c".into(), "exit 0".into()],
        };
        assert!(matches!(
            pool.run_warm(&quits, "s1", "hello", &[], Duration::from_secs(1))
                .await,
            Err(WarmFailure::Unavailable)
        ));
        let _held = pool.state.lock().await;
        assert!(matches!(
            pool.run_warm(&quits, "s1", "hello", &[], Duration::from_secs(1))
                .await,
            Err(WarmFailure::Busy)
        ));
    }

    fn image(media_type: &str, data: &str) -> VoiceTurnImage {
        VoiceTurnImage {
            media_type: media_type.into(),
            data_base64: data.into(),
            label: None,
        }
    }

    #[test]
    fn voice_images_are_allowlisted_and_bounded() {
        let good = [
            image("image/png", "iVBORw0KGgo="),
            image("image/jpeg", "/9j/"),
            image("image/webp", "UklG+A=="),
        ];
        assert_eq!(sanitize_voice_images(&good), good);
        for bad in [
            image("image/svg+xml", "PHN2Zy8+"),
            image("image/png\"", "AAAA"),
            image("image/png", ""),
            image("image/png", "AAAA\"}"),
            image("image/png", "AAAA\n"),
        ] {
            assert!(sanitize_voice_images(&[bad]).is_empty());
        }

        let four = [(); 4].map(|()| image("image/gif", "R0lG"));
        assert_eq!(sanitize_voice_images(&four).len(), VOICE_MAX_IMAGES);

        let half = "A".repeat(VOICE_MAX_IMAGE_BASE64_BYTES / 2);
        let over = [
            image("image/png", &half),
            image("image/png", &format!("{half}AAAA")),
            image("image/png", &half),
        ];
        let kept = sanitize_voice_images(&over);
        assert_eq!(kept.len(), 2, "an image over the total is skipped");
        assert!(kept.iter().all(|kept| kept.data_base64.len() == half.len()));
    }

    #[test]
    fn warm_message_is_plain_text_or_image_blocks_before_the_prompt() {
        let prompt = "What does \"Save\" do?\nUser: hi";
        let parse = |json: String| serde_json::from_str::<Value>(&json).unwrap();
        assert_eq!(
            parse(build_warm_user_message_json(prompt, &[])),
            serde_json::json!({
                "type": "user",
                "message": { "role": "user", "content": prompt },
            })
        );
        let images = [image("image/png", "iVBORw0KGgo="), image("image/jpeg", "/9j/")];
        let message = build_warm_user_message_json(prompt, &images);
        assert!(!message.contains('\n'), "one message is one line");
        assert_eq!(
            parse(message),
            serde_json::json!({
                "type": "user",
                "message": { "role": "user", "content": [
                    { "type": "image", "source": {
                        "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="
                    } },
                    { "type": "image", "source": {
                        "type": "base64", "media_type": "image/jpeg", "data": "/9j/"
                    } },
                    { "type": "text", "text": prompt },
                ] },
            })
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn screenshots_reach_claude_even_while_the_warm_worker_is_busy() {
        let home = temp_home("busy-images");
        let program = home.join("claude");
        write_fake_script(
            &program,
            r#"while IFS= read -r line; do
  case "$line" in
    *'"data":"iVBORw0KGgo="'*) seen=yes ;;
    *) seen=no ;;
  esac
  printf '{"type":"result","subtype":"success","is_error":false,"result":"saw image: %s"}\n' "$seen"
done"#,
        );
        let claude = [VoiceTurnCmd {
            program,
            harness: VoiceTurnHarness::Claude,
            custom_args: Vec::new(),
        }];
        let images = [image("image/png", "iVBORw0KGgo=")];
        let pool = VoiceTurnPool::default();
        let options = default_options();
        let turn = || {
            pool.run_voice_turn_with_candidates(
                &claude,
                &options,
                "s1",
                "What is on screen?",
                &images,
                Duration::from_secs(5),
            )
        };
        assert_eq!(turn().await.unwrap(), "saw image: yes");
        {
            let _held = pool.state.lock().await;
            assert_eq!(turn().await.unwrap(), "saw image: yes");
        }
        pool.shutdown().await;
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_text_only_agent_is_told_the_screenshots_are_missing() {
        let echo = [VoiceTurnCmd::custom("/bin/echo", Vec::new())];
        let pool = VoiceTurnPool::default();
        let images = [image("image/png", "iVBORw0KGgo=")];
        let options = default_options();
        let mut replies = Vec::new();
        for images in [&images[..0], &images[..]] {
            let reply = pool
                .run_voice_turn_with_candidates(
                    &echo,
                    &options,
                    "s1",
                    "What is on screen?",
                    images,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            replies.push(reply);
        }
        assert_eq!(replies[0], "What is on screen?");
        let reply = &replies[1];
        assert!(reply.contains("could not be delivered"), "{reply}");
        assert!(reply.ends_with("What is on screen?"), "{reply}");
    }
}
