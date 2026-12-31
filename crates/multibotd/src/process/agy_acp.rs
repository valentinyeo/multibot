//! `agy acp`: Antigravity's Agent Client Protocol server, JSON-RPC 2.0 over stdio.
//!
//! The stream-json CLI stops reading stdin until a turn emits `result`, and a background command
//! or timer holds that open for minutes. Over ACP `agy` reads every request at once. A turn whose
//! reply landed while a tool call is still open is only waiting on background work: the next
//! `session/prompt` makes `agy` answer the open one `end_turn` and reply to the new one live,
//! while the work goes on. Its completion is reported as updates during whichever turn is open.
//!
//! A prompt sent while the model is still writing gets merged into that turn and may never get
//! its own answer, so until the reply lands new prompts wait in the daemon's FIFO queue.
//!
//! None of this runs while the daemon discovers sessions, reads history or watches a transcript.
//! Every path below is `#[cold] #[inline(never)]`, so the linker keeps this module in the cold
//! text pages instead of faulting it into the 4 KiB hot pages a Pi or Cursor chat touches.

use super::rpc::{
    HostFrame, METHOD_NOT_FOUND, binary_help_prints, binary_key, parse_host_frame, read_rpc_lines,
    rpc_error, rpc_notification, rpc_request, rpc_result, support, switch, terminate,
};
use super::*;
use crate::providers::antigravity::{
    AgyAcpAccumulator, append_delivered_prompt, append_turn_notice, native_brain_transcript,
    resolve_transcript,
};
use multibot_proto::{ChatMessage, MessageBlock, MessageRole};
use serde_json::Value;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::OnceLock;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::time::{Instant, timeout};

/// Written into a persistent host's `stdin_tx` to stop it.
pub(super) const INTERRUPT_FRAME: &str = "{\"event\":\"interrupt\"}\n";
/// Force Send's cancel: the open turn only, and the host stays up for the forced prompt.
pub(super) const CANCEL_TURN_FRAME: &str = "{\"event\":\"cancel_turn\"}\n";
/// `0` keeps every Antigravity chat on stream-json. `1` skips the capability probe.
const ACP_ENV: &str = "MULTIBOT_AGY_ACP";
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a cancelled turn may take to answer before its process is stopped.
const CANCEL_GRACE: Duration = Duration::from_secs(15);
/// Seconds an idle host stays loaded. `0` never unloads one for being idle.
const IDLE_TTL_ENV: &str = "MULTIBOT_AGY_ACP_IDLE_SECS";
const DEFAULT_IDLE_TTL_SECS: u64 = 30 * 60;

/// How long an idle host stays loaded, or `None` when time-based unloading is off.
#[cold]
#[inline(never)]
fn parse_idle_ttl(raw: Option<&str>) -> Option<Duration> {
    let secs = raw
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(DEFAULT_IDLE_TTL_SECS);
    (secs > 0).then(|| Duration::from_secs(secs))
}

#[cold]
#[inline(never)]
fn acp_support() -> std::sync::MutexGuard<'static, super::rpc::Support> {
    static SUPPORT: OnceLock<Mutex<super::rpc::Support>> = OnceLock::new();
    support(&SUPPORT)
}

/// An earlier launch proved ACP does not work for this binary or this chat.
#[cold]
#[inline(never)]
fn known_unsupported(bin: &Path, session_id: &str) -> bool {
    let support = acp_support();
    support.failed_sessions.contains(session_id)
        || support.binaries.get(&binary_key(bin)) == Some(&false)
}

/// Whether `bin` serves `agy acp`, probed once per binary version.
#[cold]
#[inline(never)]
fn binary_supports_acp(bin: &Path) -> bool {
    match switch(ACP_ENV) {
        Some(false) => return false,
        Some(true) => return true,
        None => {}
    }
    let key = binary_key(bin);
    if let Some(&known) = acp_support().binaries.get(&key) {
        return known;
    }
    let supported = probe_acp_help(bin);
    acp_support().binaries.insert(key, supported);
    supported
}

/// Runs `<bin> acp --help` for the protocol banner.
#[cold]
#[inline(never)]
fn probe_acp_help(bin: &Path) -> bool {
    binary_help_prints(bin, &["acp", "--help"], "Agent Client Protocol")
}

#[cold]
#[inline(never)]
fn prompt_params(session: &str, text: &str) -> Value {
    json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]})
}

/// Which Antigravity account is signed in, as a hash so no credential stays in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LoginStamp(u64);

/// The login on disk, or `None` when there is none this daemon can read.
///
/// `agy` rewrites the file with a new access token about every hour, so its size and time say
/// nothing about the account. Only the account and its refresh token do.
#[cold]
#[inline(never)]
fn login_stamp(home: &Path) -> Option<LoginStamp> {
    let raw =
        std::fs::read(home.join(".gemini/antigravity-cli/antigravity-oauth-token-unified")).ok()?;
    let login: Value = serde_json::from_slice(&raw).ok()?;
    let refresh_token = login.pointer("/token/refresh_token").and_then(Value::as_str);
    let email = login.get("id_token_email").and_then(Value::as_str);
    if refresh_token.is_none() && email.is_none() {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    (refresh_token, email).hash(&mut hasher);
    Some(LoginStamp(hasher.finish()))
}

/// Whether a host that `launched` with one login would answer with an outdated one. A missing
/// or half-written login file never counts as a change.
#[cold]
#[inline(never)]
pub(super) fn login_changed(home: &Path, launched: Option<&Option<LoginStamp>>) -> bool {
    launched.is_some_and(|launched| {
        login_stamp(home).is_some_and(|current| *launched != Some(current))
    })
}

/// Whether a fresh `agy acp` is likely to get past this error: it reads the login and the model
/// list once, at launch.
#[cold]
#[inline(never)]
fn is_recoverable_agy_acp_error(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    [
        "model not found",
        "unknown model",
        "invalid model",
        "unauthenticated",
        "unauthorized",
        "token expired",
        "invalid_grant",
        "not logged in",
        "login required",
        "authentication",
    ]
    .iter()
    .any(|needle| detail.contains(needle))
}

/// Longest error text shown in the chat.
const MAX_ERROR_CHARS: usize = 2048;

/// The `message` of a JSON-RPC error plus the reason in its `data`, because `agy` can say
/// `Internal error` and put what really happened there.
#[cold]
#[inline(never)]
fn rpc_error_detail(error: &Value) -> String {
    let message = error.get("message").and_then(Value::as_str);
    let data = error.get("data").filter(|data| !data.is_null());
    let reason = data.map(|data| {
        [Some(data), data.get("details"), data.get("message")]
            .into_iter()
            .flatten()
            .find_map(Value::as_str)
            .map_or_else(|| data.to_string(), String::from)
    });
    let detail = match (message, reason) {
        (Some(message), Some(reason)) if !message.contains(&reason) => {
            format!("{message}: {reason}")
        }
        (Some(message), _) => message.to_string(),
        (None, Some(reason)) => reason,
        (None, None) => error.to_string(),
    };
    detail.chars().take(MAX_ERROR_CHARS).collect()
}

/// Why an answered `session/prompt` left the user without a reply.
#[derive(Debug, PartialEq)]
struct TurnFailure {
    detail: String,
    /// A fresh host may answer the same prompt, and this one did nothing yet that a resend
    /// would repeat.
    relaunch: bool,
}

/// Judges one `session/prompt` answer. `replied` means assistant text arrived; `worked` means
/// the agent produced any output at all, so a resend could run its tools twice.
#[cold]
#[inline(never)]
fn turn_failure(
    result: &std::result::Result<Value, String>,
    replied: bool,
    worked: bool,
) -> Option<TurnFailure> {
    let done = match result {
        Err(detail) => {
            return Some(TurnFailure {
                detail: detail.clone(),
                relaunch: !worked && is_recoverable_agy_acp_error(detail),
            });
        }
        Ok(done) => done,
    };
    let reason = stop_reason(done);
    if replied || reason == "cancelled" {
        return None;
    }
    Some(TurnFailure {
        detail: if reason == "end_turn" {
            "the turn ended without a reply".into()
        } else {
            format!("the turn ended without a reply ({reason})")
        },
        // With a stale model list `agy` logs `model not found` but answers a plain `end_turn`.
        relaunch: !worked
            && !matches!(reason, "refusal" | "max_tokens" | "max_turn_requests"),
    })
}

fn stop_reason(done: &Value) -> &str {
    done.get("stopReason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn")
}

/// One message `agy acp` wrote to stdout.
#[derive(Debug, PartialEq)]
enum Incoming {
    /// The answer to one of our requests.
    Response {
        id: u64,
        result: std::result::Result<Value, String>,
    },
    /// The `update` of a `session/update` notification.
    Update(Value),
    /// A request the agent sends the client, such as `session/request_permission`.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Ignored,
}

#[cold]
#[inline(never)]
fn parse_incoming(value: &Value) -> Incoming {
    let method = value.get("method").and_then(Value::as_str);
    let id = value.get("id").filter(|id| !id.is_null());
    match (method, id) {
        (Some("session/update"), None) => {
            Incoming::Update(value.pointer("/params/update").cloned().unwrap_or_default())
        }
        (Some(method), Some(id)) => Incoming::Request {
            id: id.clone(),
            method: method.to_string(),
            params: value.get("params").cloned().unwrap_or_default(),
        },
        (None, Some(id)) => {
            let Some(id) = id.as_u64() else {
                return Incoming::Ignored;
            };
            let result = match value.get("error") {
                Some(error) => Err(rpc_error_detail(error)),
                None => Ok(value.get("result").cloned().unwrap_or_default()),
            };
            Incoming::Response { id, result }
        }
        _ => Incoming::Ignored,
    }
}

/// Chats on ACP run with `--dangerously-skip-permissions`, so a permission request should not
/// arrive. If one does, it gets the same answer full access gives.
#[cold]
#[inline(never)]
fn permission_outcome(params: &Value) -> Value {
    let option_id = params
        .get("options")
        .and_then(Value::as_array)
        .and_then(|options| {
            ["allow_always", "allow_once"].iter().find_map(|kind| {
                options
                    .iter()
                    .find(|o| o.get("kind").and_then(Value::as_str) == Some(*kind))
            })
        })
        .and_then(|option| option.get("optionId"))
        .cloned();
    match option_id {
        Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

enum OpenFailure {
    /// `initialize` failed: this binary does not speak ACP.
    Initialize(anyhow::Error),
    /// The binary speaks ACP but could not open this chat's conversation.
    Session(anyhow::Error),
}

struct AcpLink {
    stdin: ChildStdin,
    next_id: u64,
}

impl AcpLink {
    #[cold]
    #[inline(never)]
    async fn write(&mut self, line: &str) -> std::io::Result<()> {
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await
    }

    #[cold]
    #[inline(never)]
    async fn send_request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(&rpc_request(id, method, params))
            .await
            .with_context(|| format!("writing {method} to agy acp"))?;
        Ok(id)
    }

    /// Sends a request and waits for its answer. Updates that arrive meanwhile belong to no
    /// turn of ours (command lists, a `session/load` replay) and are dropped.
    #[cold]
    #[inline(never)]
    async fn call(
        &mut self,
        lines: &mut mpsc::UnboundedReceiver<Value>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let id = self.send_request(method, params).await?;
        while let Some(value) = lines.recv().await {
            match parse_incoming(&value) {
                Incoming::Response { id: got, result } if got == id => {
                    return result.map_err(|err| anyhow!("{method} failed: {err}"));
                }
                Incoming::Request {
                    id: request_id,
                    method: request,
                    params,
                } => self.answer(&request_id, &request, &params).await?,
                _ => {}
            }
        }
        Err(anyhow!("agy acp exited before answering {method}"))
    }

    #[cold]
    #[inline(never)]
    async fn answer(&mut self, id: &Value, method: &str, params: &Value) -> Result<()> {
        let line = if method == "session/request_permission" {
            rpc_result(id, permission_outcome(params))
        } else {
            rpc_error(
                id,
                METHOD_NOT_FOUND,
                &format!("multibotd does not implement {method}"),
            )
        };
        self.write(&line).await.context("answering agy acp")
    }

    /// `initialize`, then `session/new` or a resume of the chat's conversation, then its model.
    #[cold]
    #[inline(never)]
    async fn open(
        &mut self,
        lines: &mut mpsc::UnboundedReceiver<Value>,
        launch: &AcpLaunch,
    ) -> std::result::Result<String, OpenFailure> {
        let init = timeout(
            INIT_TIMEOUT,
            self.call(
                lines,
                "initialize",
                initialize_params(),
            ),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow!("initialize timed out")))
        .and_then(|init| {
            init.get("protocolVersion")
                .is_some()
                .then_some(init)
                .ok_or_else(|| anyhow!("initialize returned no protocolVersion"))
        })
        .map_err(OpenFailure::Initialize)?;
        let session = timeout(SESSION_TIMEOUT, self.open_session(lines, launch, &init))
            .await
            .unwrap_or_else(|_| Err(anyhow!("opening the session timed out")))
            .map_err(OpenFailure::Session)?;
        if let Some(model) = &launch.model {
            let params = json!({"sessionId": session, "modelId": model});
            match timeout(
                SESSION_TIMEOUT,
                self.call(lines, "session/set_model", params),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => eprintln!("agy acp kept its default model, not {model}: {err:#}"),
                Err(_) => eprintln!("agy acp kept its default model, not {model}: timed out"),
            }
        }
        Ok(session)
    }

    #[cold]
    #[inline(never)]
    async fn open_session(
        &mut self,
        lines: &mut mpsc::UnboundedReceiver<Value>,
        launch: &AcpLaunch,
        init: &Value,
    ) -> Result<String> {
        let cwd = launch.acp_cwd.to_string_lossy();
        let Some(conversation) = &launch.conversation else {
            let created = self
                .call(lines, "session/new", json!({"cwd": cwd, "mcpServers": []}))
                .await?;
            return created
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(String::from)
                .ok_or_else(|| anyhow!("session/new returned no sessionId"));
        };
        let caps = init.get("agentCapabilities");
        let params = json!({"sessionId": conversation, "cwd": cwd, "mcpServers": []});
        if caps
            .and_then(|c| c.pointer("/sessionCapabilities/resume"))
            .is_some()
        {
            self.call(lines, "session/resume", params).await?;
        } else if caps
            .and_then(|c| c.get("loadSession"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            // `call` drops the history replay that arrives before the answer.
            self.call(lines, "session/load", params).await?;
        } else {
            return Err(anyhow!("agy acp cannot resume conversations"));
        }
        Ok(conversation.clone())
    }
}

fn initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": {"readTextFile": false, "writeTextFile": false},
            "terminal": false,
        },
        "clientInfo": {"name": "multibotd", "version": env!("CARGO_PKG_VERSION")},
    })
}

/// Branches an Antigravity conversation after the turn that holds `step-<after_step>` over a
/// one-shot `agy acp`, or opens an empty one when `after_step` is `None`. Returns the new
/// conversation's id. The original conversation is left as it was.
#[cold]
#[inline(never)]
pub(super) async fn fork_conversation(
    bin: &Path,
    cwd: &Path,
    conversation: &str,
    after_step: Option<u64>,
) -> Result<String> {
    let mut cmd = Command::new(bin);
    platform::apply_no_window(&mut cmd);
    cmd.kill_on_drop(true)
        .args(["acp", "--stdio", "--dangerously-skip-permissions"])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child =
        spawn_with_retry(&mut cmd).with_context(|| format!("spawning {} acp", bin.display()))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(anyhow!("failed to capture agy acp stdio"));
    };
    let (tx, mut lines) = mpsc::unbounded_channel();
    let reader = tokio::spawn(read_rpc_lines(stdout, tx));
    let mut link = AcpLink { stdin, next_id: 0 };
    let cwd = cwd.to_string_lossy();
    let params = match after_step {
        Some(step) => json!({
            "sessionId": conversation,
            "cwd": cwd,
            "_meta": {"jetbrains": {"air": {"fork": {"messageId": format!("step-{step}")}}}},
        }),
        None => json!({"cwd": cwd, "mcpServers": []}),
    };
    let method = if after_step.is_some() {
        "session/fork"
    } else {
        "session/new"
    };
    let result = async {
        timeout(
            INIT_TIMEOUT,
            link.call(&mut lines, "initialize", initialize_params()),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow!("initialize timed out")))?;
        let opened = timeout(SESSION_TIMEOUT, link.call(&mut lines, method, params))
            .await
            .unwrap_or_else(|_| Err(anyhow!("{method} timed out")))?;
        opened
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(String::from)
            .ok_or_else(|| anyhow!("{method} returned no sessionId"))
    }
    .await;
    drop(link);
    let _ = child.start_kill();
    let _ = child.wait().await;
    reader.abort();
    result
}

/// The open `session/prompt`.
struct InFlightPrompt {
    rpc_id: u64,
    sent_at_ms: i64,
    text: String,
    /// The prompt is noted as delivered.
    recorded: bool,
    /// The agent produced any output for this prompt.
    answering: bool,
    /// Assistant text arrived for this prompt.
    replied: bool,
}

impl InFlightPrompt {
    fn new(rpc_id: u64, sent_at_ms: i64, text: String) -> Self {
        Self {
            rpc_id,
            sent_at_ms,
            text,
            recorded: false,
            answering: false,
            replied: false,
        }
    }
}

/// Whether an update shows the agent working on a turn, not just reporting session state.
#[cold]
#[inline(never)]
fn is_turn_output(update: &Value) -> bool {
    matches!(
        update.get("sessionUpdate").and_then(Value::as_str),
        Some("agent_message_chunk" | "agent_thought_chunk" | "tool_call")
    )
}

struct AcpLaunch {
    session_id: String,
    pid: u32,
    bin: PathBuf,
    cwd: Option<String>,
    /// Absolute working directory ACP requires for `session/new` and resume.
    acp_cwd: PathBuf,
    conversation: Option<String>,
    model: Option<String>,
    options: SessionOptions,
    history_path: PathBuf,
    text: String,
    /// `text` already failed on an earlier host, which recorded the user's row.
    retried: bool,
}

impl ProcessManager {
    /// Whether this Antigravity launch should try `agy acp` first.
    pub(super) fn agy_acp_enabled(
        &self,
        bin: &Path,
        session_id: &str,
        options: Option<&SessionOptions>,
    ) -> bool {
        // `agy acp` has no `auto` mode and asks the client before tools in its other modes. Only
        // full access maps onto it; Ask and Auto stay on stream-json.
        if !matches!(
            options.and_then(|o| o.permission),
            None | Some(PermissionLevel::FullAccess)
        ) || known_unsupported(bin, session_id)
        {
            return false;
        }
        #[cfg(test)]
        if let Some(force) = *self.test_agy_acp.lock().unwrap_or_else(|e| e.into_inner()) {
            return force;
        }
        binary_supports_acp(bin)
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_agy_acp(
        self: &Arc<Self>,
        session_id: &str,
        bin: &Path,
        cwd: Option<&str>,
        text: &str,
        options: Option<&SessionOptions>,
        conversation: Option<String>,
        history_path: PathBuf,
        token: u64,
    ) -> Result<String> {
        let dir = cwd.filter(|dir| !dir.trim().is_empty());
        let mut cmd = Command::new(bin);
        platform::apply_no_window(&mut cmd);
        cmd.kill_on_drop(true);
        cmd.env("MULTIBOT_SESSION_ID", session_id)
            .env("MULTIBOT_BIN", self.multibot_bin())
            .args(["acp", "--stdio", "--dangerously-skip-permissions"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = dir {
            cmd.current_dir(dir);
        }
        // Read before the spawn: a login that lands in between must look changed, not current.
        let login = login_stamp(&self.home);
        let mut child = spawn_with_retry(&mut cmd)
            .with_context(|| format!("spawning {} acp", bin.display()))?;
        let pid = child.id().unwrap_or(0);
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.start_kill();
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            return Err(anyhow!("failed to capture agy acp stdio"));
        };
        if let Some(conv_id) = conversation.as_deref()
            && !history_path.starts_with(self.home.join(".multibot"))
        {
            self.record_resumed_agy_session(conv_id, cwd, &history_path);
        }
        let options = options.cloned().unwrap_or_default();
        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<String>();
        let child = self.promote_child(
            session_id,
            AgentKind::Antigravity,
            token,
            ActiveProcess {
                options: options.clone(),
                pid,
                cwd: cwd.map(String::from),
                source_path: history_path.clone(),
                stdin_tx: Some(stdin_tx),
                busy: true,
                awaiting_result: false,
                interrupted: false,
                acp: true,
                cancelling: None,
                idle_since: None,
                prompt_delivered: false,
            },
            child,
        )?;
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .agy_logins
            .insert(pid, login);
        let retried = self.is_acp_resend(session_id);
        let acp_cwd = dir
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| self.home.clone());
        let launch = AcpLaunch {
            session_id: session_id.to_string(),
            pid,
            bin: bin.to_path_buf(),
            cwd: cwd.map(String::from),
            acp_cwd: std::path::absolute(&acp_cwd).unwrap_or(acp_cwd),
            conversation,
            model: resolve_antigravity_model(options.model.as_deref(), options.effort),
            options,
            history_path: history_path.clone(),
            text: text.to_string(),
            retried,
        };
        let driver = tokio::spawn(Arc::clone(self).drive_agy_acp(launch, stdin, stdout, stdin_rx));
        let mgr = Arc::clone(self);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            let mut child = child;
            let (status, stderr, driver) =
                tokio::join!(child.wait(), stream::read_codex_stderr(stderr), driver);
            let detail = driver.ok().flatten().or(stderr);
            let unanswered = mgr.is_open_turn(&sid, pid);
            mgr.report_child_failure(&sid, pid, status, detail.clone());
            if unanswered {
                let detail = detail.unwrap_or_else(|| "agy stopped before it answered".into());
                mgr.show_turn_error(&sid, &history_path, &detail);
            }
            mgr.on_process_exit(&sid, pid);
        });
        Ok(format!("dispatched agy acp (pid {pid})"))
    }

    /// Runs one `agy acp` host: the handshake, then prompts from `frames` and updates from the
    /// agent until either side closes. Returns the last error `agy` reported.
    #[cold]
    #[inline(never)]
    async fn drive_agy_acp(
        self: Arc<Self>,
        launch: AcpLaunch,
        stdin: ChildStdin,
        stdout: ChildStdout,
        mut frames: mpsc::UnboundedReceiver<String>,
    ) -> Option<String> {
        let (line_tx, mut lines) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_rpc_lines(stdout, line_tx));
        let mut link = AcpLink { stdin, next_id: 0 };
        let session = match link.open(&mut lines, &launch).await {
            Ok(session) => session,
            Err(failure) => {
                let reason = {
                    let mut support = acp_support();
                    match failure {
                        OpenFailure::Initialize(err) => {
                            support.binaries.insert(binary_key(&launch.bin), false);
                            format!("{err:#}")
                        }
                        OpenFailure::Session(err) => {
                            support.failed_sessions.insert(launch.session_id.clone());
                            format!("{err:#}")
                        }
                    }
                };
                drop(link);
                terminate(launch.pid);
                self.fall_back_to_stream_json(&launch, &reason);
                return None;
            }
        };
        let sid = launch.session_id.as_str();
        let pid = launch.pid;
        if !launch.retried
            && launch.history_path.starts_with(self.home.join(".multibot"))
            && let Err(err) = append_agy_user_row(
                &launch.history_path,
                sid,
                launch.cwd.as_deref(),
                &launch.text,
                self.next_seq(),
            )
        {
            eprintln!("failed to record Antigravity prompt for {sid}: {err:#}");
        }
        self.apply_acp_output(
            &launch,
            AgyStreamOutput::Init {
                conversation_id: Some(session.clone()),
                model: launch.model.clone(),
            },
        );
        let mut acc = AgyAcpAccumulator::new();
        let mut last_error = None;
        let mut cancel_by: Option<Instant> = None;
        let mut cancel_ignored = false;
        // One relaunch per prompt: a host that was started for a resend never starts another.
        let mut may_relaunch = !launch.retried;
        let sent_at_ms = now_ms();
        // The handshake is done once `session/prompt` goes out, so the prompt is delivered.
        let mut in_flight = match link
            .send_request("session/prompt", prompt_params(&session, &launch.text))
            .await
        {
            Ok(rpc_id) => {
                self.prompt_delivered(sid, pid);
                Some(InFlightPrompt::new(rpc_id, sent_at_ms, launch.text.clone()))
            }
            Err(err) => {
                last_error = Some(format!("{err:#}"));
                None
            }
        };
        while last_error.is_none() {
            tokio::select! {
                incoming = lines.recv() => {
                    let Some(value) = incoming else { break };
                    match parse_incoming(&value) {
                        Incoming::Update(update) => {
                            if let Some(prompt) = &mut in_flight
                                && !prompt.answering
                                && is_turn_output(&update)
                            {
                                prompt.answering = true;
                                self.record_accepted_prompt(&session, prompt);
                            }
                            let mut replied = false;
                            for out in acc.feed_update(&update, Some(now_ms())) {
                                replied |= matches!(out, AgyStreamOutput::AssistantMessage(_));
                                self.apply_acp_output(&launch, out);
                            }
                            if let Some(prompt) = in_flight.as_mut().filter(|_| replied) {
                                prompt.replied = true;
                                if acc.has_open_tools() {
                                    self.acp_reply_landed(sid, pid);
                                }
                            }
                        }
                        Incoming::Response { id, result }
                            if in_flight.as_ref().is_some_and(|p| p.rpc_id == id) =>
                        {
                            let Some(mut prompt) = in_flight.take() else {
                                continue;
                            };
                            cancel_by = None;
                            let stop = result.as_ref().ok().map(|done| stop_reason(done).to_string());
                            let ended = acc.finish_turn(stop.as_deref(), Some(now_ms()));
                            let replied = prompt.replied
                                || ended
                                    .iter()
                                    .any(|out| matches!(out, AgyStreamOutput::AssistantMessage(_)));
                            let failure = turn_failure(&result, replied, prompt.answering);
                            if may_relaunch
                                && failure.as_ref().is_some_and(|failure| failure.relaunch)
                                && self.requeue_for_fresh_host(&launch, &prompt.text)
                            {
                                drop(link);
                                terminate(pid);
                                self.drain_next_queued(sid);
                                if self.is_retiring() {
                                    // The hub that takes over sends it.
                                    self.notify_session_working(sid, false);
                                }
                                return None;
                            }
                            may_relaunch = true;
                            // A cancelled turn is recorded too: `agy` had already committed its
                            // prompt. This runs before the drain below sends the next one.
                            if result.is_ok() {
                                self.record_accepted_prompt(&session, &mut prompt);
                            }
                            for out in ended {
                                self.apply_acp_output(&launch, out);
                            }
                            self.finish_room_turn(sid, pid, failure.is_none()
                                && !matches!(stop.as_deref(), Some("cancelled" | "refusal")));
                            self.finish_acp_turn(
                                sid,
                                pid,
                                failure.map(|failure| failure.detail),
                                acc.has_background_work(),
                            );
                        }
                        Incoming::Request { id, method, params } => {
                            if link.answer(&id, &method, &params).await.is_err() {
                                break;
                            }
                        }
                        Incoming::Response { .. } | Incoming::Ignored => {}
                    }
                }
                frame = frames.recv() => {
                    // The daemon dropped this host: an option change, shutdown or failed send.
                    let Some(frame) = frame else { break };
                    match parse_host_frame(&frame) {
                        HostFrame::Prompt(text) => {
                            if let Some(out) = acc.flush(Some(now_ms())) {
                                self.apply_acp_output(&launch, out);
                            }
                            let sent_at_ms = now_ms();
                            // A turn still open for background work ends with its own
                            // `end_turn`, which no longer matches `in_flight` and is dropped.
                            match link
                                .send_request("session/prompt", prompt_params(&session, &text))
                                .await
                            {
                                Ok(rpc_id) => {
                                    in_flight =
                                        Some(InFlightPrompt::new(rpc_id, sent_at_ms, text));
                                    self.prompt_delivered(sid, pid);
                                }
                                Err(err) => {
                                    last_error = Some(format!("{err:#}"));
                                    break;
                                }
                            }
                        }
                        HostFrame::Interrupt => {
                            let cancel = rpc_notification(
                                "session/cancel",
                                json!({"sessionId": session}),
                            );
                            if link.write(&cancel).await.is_err() {
                                break;
                            }
                            if in_flight.is_some() {
                                cancel_by = Some(Instant::now() + CANCEL_GRACE);
                            } else {
                                self.finish_acp_turn(sid, pid, None, acc.has_background_work());
                            }
                        }
                        // With no turn open, the one Force Send meant already ended and the
                        // forced prompt may be the next frame. That turn must not be cancelled.
                        HostFrame::CancelTurn if in_flight.is_some() => {
                            let cancel = rpc_notification(
                                "session/cancel",
                                json!({"sessionId": session}),
                            );
                            if link.write(&cancel).await.is_err() {
                                break;
                            }
                        }
                        HostFrame::CancelTurn | HostFrame::Reply(_) | HostFrame::Ignored => {}
                    }
                }
                _ = tokio::time::sleep_until(cancel_by.unwrap_or_else(Instant::now)),
                    if cancel_by.is_some() =>
                {
                    cancel_ignored = true;
                    break;
                }
            }
        }
        if let Some(out) = acc.flush(Some(now_ms())) {
            self.apply_acp_output(&launch, out);
        }
        drop(link);
        if cancel_ignored {
            terminate(pid);
        }
        // A child that inherited `agy`'s stdout could keep the pipe open after it exits.
        let reader_error = timeout(Duration::from_secs(5), reader)
            .await
            .ok()
            .and_then(|joined| joined.ok())
            .flatten();
        last_error.or(reader_error)
    }

    /// Notes a prompt `agy` accepted, because its own transcript can leave one out. A chat with
    /// no native transcript yet reads the hosted history, which already has the user's row.
    #[cold]
    #[inline(never)]
    fn record_accepted_prompt(&self, conversation: &str, prompt: &mut InFlightPrompt) {
        if prompt.recorded || native_brain_transcript(&self.home, conversation).is_none() {
            return;
        }
        prompt.recorded = true;
        let id = format!("agy-delivered-{}-{}", prompt.sent_at_ms, self.next_seq());
        if let Err(err) =
            append_delivered_prompt(&self.home, conversation, &id, prompt.sent_at_ms, &prompt.text)
        {
            eprintln!("failed to record the delivered Antigravity prompt {id}: {err:#}");
        }
    }

    #[cold]
    #[inline(never)]
    fn apply_acp_output(&self, launch: &AcpLaunch, out: AgyStreamOutput) {
        self.room_agy_output(&launch.session_id, launch.pid, &out);
        apply_agy_stream_output(
            &self.home,
            &launch.session_id,
            &launch.history_path,
            out,
            self.next_seq(),
        );
    }

    /// The open turn's reply landed and only background work keeps it open. The chat takes the
    /// next prompt live now, the way stream-json only can after `result`.
    #[cold]
    #[inline(never)]
    fn acp_reply_landed(self: &Arc<Self>, session_id: &str, pid: u32) {
        // A room turn must retain its scope until the prompt response, not an early text chunk.
        if self.has_room_turn(session_id) {
            return;
        }
        let freed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match state
                .active
                .get_mut(session_id)
                .and_then(ActiveSlot::running_mut)
            {
                Some(p) if p.pid == pid && p.busy && !p.interrupted => {
                    p.busy = false;
                    p.cancelling = None;
                    state.background_turns.insert(pid);
                    true
                }
                _ => false,
            }
        };
        if freed {
            self.notify_session_working(session_id, false);
            self.drain_next_queued(session_id);
        }
    }

    /// A `session/prompt` answered: the chat is idle and its next queued prompt goes out live
    /// over the same process, even while background work keeps running. Such work also keeps the
    /// host loaded, because stopping the host would stop it.
    #[cold]
    #[inline(never)]
    fn finish_acp_turn(
        self: &Arc<Self>,
        session_id: &str,
        pid: u32,
        failure: Option<String>,
        background_work: bool,
    ) {
        self.finish_room_turn(session_id, pid, failure.is_none());
        let ended = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.background_turns.remove(&pid);
            match state
                .active
                .get_mut(session_id)
                .and_then(ActiveSlot::running_mut)
            {
                Some(p) if p.pid == pid && !p.interrupted => {
                    p.busy = false;
                    p.cancelling = None;
                    p.idle_since = (!background_work).then(Instant::now);
                    Some(p.source_path.clone())
                }
                _ => None,
            }
        };
        let Some(history_path) = ended else {
            return;
        };
        self.record_turn_outcome(
            session_id,
            pid,
            failure.is_none(),
            failure.as_deref().unwrap_or(""),
        );
        if let Some(detail) = failure {
            let _ = self.out_tx.send(ServerEvent::PromptStatus {
                session_id: session_id.into(),
                message_id: String::new(),
                status: "failed".into(),
                detail: format!("Antigravity turn failed: {detail}"),
                preview: None,
            });
            self.show_turn_error(session_id, &history_path, &detail);
        }
        self.notify_session_working(session_id, false);
        self.drain_next_queued(session_id);
        // A login that changed during this turn: the drain replaced the host if a prompt waited.
        self.recycle_stale_agy_acp_hosts();
        self.arm_agy_acp_idle_unload(session_id, pid);
    }

    /// Writes a failed turn's error into the chat, so it is still there after a chat switch or
    /// a restart, and marks the chat unread like any reply.
    #[cold]
    #[inline(never)]
    fn show_turn_error(&self, session_id: &str, history_path: &Path, detail: &str) {
        let now = now_ms();
        let text = format!("Antigravity error: {detail}");
        let message = ChatMessage {
            id: format!("agy-error-{now}-{}", self.next_seq()),
            role: MessageRole::Assistant,
            blocks: vec![MessageBlock::Text { text: text.clone() }],
            text,
            timestamp_ms: Some(now),
            ..Default::default()
        };
        let transcript = resolve_transcript(&self.home, session_id, history_path);
        let hosted = transcript.starts_with(self.home.join(".multibot"));
        let saved = if hosted {
            append_history_record(
                &transcript,
                &json!({
                    "type": "multibot_history",
                    "session_id": session_id,
                    "row": {
                        "id": message.id,
                        "role": "assistant",
                        "text": message.text,
                        "timestamp_ms": now,
                    }
                }),
            )
        } else {
            append_turn_notice(&self.home, &transcript, &message)
        };
        if let Err(err) = saved {
            eprintln!("failed to save the Antigravity error for {session_id}: {err:#}");
        }
        let _ = self.out_tx.send(ServerEvent::HistoryAppend {
            session_id: session_id.into(),
            messages: vec![message],
            latest_offset: None,
            working: Some(false),
            todos: Vec::new(),
            probe_sha256: None,
        });
        if !hosted {
            // No watched transcript changed, so nothing else refreshes the session list.
            self.publish_session_summary(session_id);
        }
    }

    /// Whether the prompt being dispatched already ran on an earlier host. That host recorded the
    /// user's row, so this launch must not add it again.
    pub(super) fn is_acp_resend(&self, session_id: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .dispatching
            .get(session_id)
            .is_some_and(|prompt| prompt.acp_retried)
    }

    /// Whether `pid` still owes the chat an answer. Stop and Force Send end a turn on purpose.
    fn is_open_turn(&self, session_id: &str, pid: u32) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .is_some_and(|p| p.pid == pid && p.busy && !p.interrupted)
    }

    /// Whether `pid` is an `agy acp` host between turns. Its exit fails no prompt.
    pub(super) fn is_idle_agy_acp_host(&self, session_id: &str, pid: u32) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.agy_logins.contains_key(&pid)
            && state
                .active
                .get(session_id)
                .and_then(ActiveSlot::running)
                .is_some_and(|p| p.pid == pid && !p.busy)
    }

    /// Stops idle `agy acp` hosts that started with another login. `agy` reads the login once,
    /// so they would answer on the old account; the next prompt starts a fresh host.
    #[cold]
    #[inline(never)]
    pub(crate) fn recycle_stale_agy_acp_hosts(&self) {
        if self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .agy_logins
            .is_empty()
        {
            return;
        }
        if let Some(current) = login_stamp(&self.home) {
            self.unload_idle_agy_acp_hosts(|_, _, launched| launched != Some(current));
        }
    }

    /// Stops `agy acp` hosts that sat idle for `ttl`, to give their memory back.
    #[cold]
    #[inline(never)]
    fn reap_idle_agy_acp_hosts(&self, ttl: Duration) {
        self.unload_idle_agy_acp_hosts(|_, p, _| {
            p.idle_since.is_some_and(|since| since.elapsed() >= ttl)
        });
    }

    /// Stops this chat's `agy acp` host if it is idle. An open turn keeps running.
    #[cold]
    #[inline(never)]
    pub(super) fn unload_idle_agy_acp_host(&self, session_id: &str) {
        self.unload_idle_agy_acp_hosts(|sid, _, _| sid == session_id);
    }

    /// Stops every idle `agy acp` host that is `due`, given its chat, process and launch login.
    /// The chat stays, and its next prompt resumes the conversation on a fresh host. A host with
    /// an open turn, background work or a waiting prompt is never stopped.
    #[cold]
    #[inline(never)]
    fn unload_idle_agy_acp_hosts(
        &self,
        due: impl Fn(&str, &ActiveProcess, Option<LoginStamp>) -> bool,
    ) {
        let mut pids = Vec::new();
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let state = &mut *guard;
            state.active.retain(|sid, slot| {
                if slot.busy() {
                    return true;
                }
                let Some(p) = slot.running() else {
                    return true;
                };
                // `p.acp` is also true for `codex app-server`; only `agy` hosts have a login here.
                let Some(login) = state.agy_logins.get(&p.pid) else {
                    return true;
                };
                if p.idle_since.is_none()
                    || state.background_turns.contains(&p.pid)
                    || state.queues.get(sid).is_some_and(|queue| !queue.is_empty())
                    || !due(sid, p, *login)
                {
                    return true;
                }
                state
                    .agy_unloaded_options
                    .insert(sid.clone(), p.options.clone());
                pids.push(p.pid);
                false
            });
            for pid in &pids {
                state.agy_logins.remove(pid);
            }
        }
        // The slot is gone, so the exit reads as a stop on purpose and fails no prompt.
        for pid in pids {
            terminate(pid);
        }
    }

    /// Since when `pid` is this chat's idle `agy acp` host.
    #[cold]
    #[inline(never)]
    fn agy_acp_idle_since(&self, session_id: &str, pid: u32) -> Option<Instant> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .active
            .get(session_id)
            .and_then(ActiveSlot::running)
            .filter(|p| p.pid == pid && state.agy_logins.contains_key(&pid))
            .and_then(|p| p.idle_since)
    }

    /// Wakes once when a host that just went idle is due for unloading, so nothing runs while no
    /// host is idle. A host kept only for a waiting prompt is checked again one `ttl` later.
    #[cold]
    #[inline(never)]
    pub(super) fn arm_agy_acp_idle_unload(self: &Arc<Self>, session_id: &str, pid: u32) {
        let Some(ttl) = self.agy_acp_idle_ttl() else {
            return;
        };
        let Some(since) = self.agy_acp_idle_since(session_id, pid) else {
            return;
        };
        let mgr = Arc::downgrade(self);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(ttl).await;
                let Some(mgr) = mgr.upgrade() else {
                    return;
                };
                mgr.reap_idle_agy_acp_hosts(ttl);
                if mgr.agy_acp_idle_since(&sid, pid) != Some(since) {
                    return;
                }
            }
        });
    }

    #[cold]
    #[inline(never)]
    fn agy_acp_idle_ttl(&self) -> Option<Duration> {
        #[cfg(test)]
        if let Some(ttl) = *self
            .test_agy_acp_idle_ttl
            .lock()
            .unwrap_or_else(|e| e.into_inner())
        {
            return Some(ttl);
        }
        parse_idle_ttl(std::env::var(IDLE_TTL_ENV).ok().as_deref())
    }

    /// Takes a failed prompt off this host and puts it first in the queue, so the next drain
    /// starts a fresh `agy acp` for it. False when the user stopped or force-sent over the turn.
    #[cold]
    #[inline(never)]
    fn requeue_for_fresh_host(&self, launch: &AcpLaunch, text: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let open = state
            .active
            .get(&launch.session_id)
            .and_then(ActiveSlot::running)
            .is_some_and(|p| {
                p.pid == launch.pid && !p.interrupted && p.cancelling.is_none()
            });
        if !open {
            return false;
        }
        eprintln!("restarting a stale agy acp for {}", launch.session_id);
        state.active.remove(&launch.session_id);
        state.background_turns.remove(&launch.pid);
        self.requeue_first(&mut state, launch, text, true);
        true
    }

    fn requeue_first(
        &self,
        state: &mut ProcessState,
        launch: &AcpLaunch,
        text: &str,
        acp_retried: bool,
    ) {
        let sid = &launch.session_id;
        let prompt = QueuedPrompt {
            // This prompt already left the tray before the ACP launch.
            forcing: true,
            acp_retried,
            room: state.room_turns.remove(sid).map(|capture| capture.turn),
            message_id: format!("q-{}-{}", now_ms(), self.next_seq()),
            agent: AgentKind::Antigravity,
            cwd: launch.cwd.clone(),
            text: text.to_string(),
            options: Some(launch.options.clone()),
        };
        state
            .queues
            .entry(sid.clone())
            .or_default()
            .push_front(prompt);
        self.persist_queue(state, sid);
    }

    /// The handshake failed, so this prompt goes back to the front of the queue and the drain
    /// relaunches it over stream-json. A launch that was stopped or force-sent over drops it.
    #[cold]
    #[inline(never)]
    fn fall_back_to_stream_json(self: &Arc<Self>, launch: &AcpLaunch, reason: &str) {
        let sid = &launch.session_id;
        eprintln!("agy acp unavailable for {sid}, using stream-json: {reason}");
        let interrupted = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let interrupted = match state.active.get(sid).and_then(ActiveSlot::running) {
                Some(p) if p.pid == launch.pid => p.interrupted || p.cancelling.is_some(),
                _ => return,
            };
            state.active.remove(sid);
            if !interrupted {
                self.requeue_first(&mut state, launch, &launch.text, launch.retried);
            }
            interrupted
        };
        if interrupted {
            self.notify_session_working(sid, false);
        }
        self.drain_next_queued(sid);
    }
}

#[cfg(test)]
#[path = "agy_acp_tests.rs"]
mod tests;
