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

use super::*;
use crate::providers::antigravity::AgyAcpAccumulator;
use serde_json::Value;
use std::sync::OnceLock;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::time::{Instant, timeout};

/// Written into an ACP host's `stdin_tx` to cancel its turn; the driver sends `session/cancel`.
pub(super) const INTERRUPT_FRAME: &str = "{\"event\":\"interrupt\"}\n";
/// Force Send's cancel: `session/cancel` for the open turn only, and the host stays up.
pub(super) const CANCEL_TURN_FRAME: &str = "{\"event\":\"cancel_turn\"}\n";
/// `0` keeps every Antigravity chat on stream-json. `1` skips the capability probe.
const ACP_ENV: &str = "MULTIBOT_AGY_ACP";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a cancelled turn may take to answer before its process is stopped.
const CANCEL_GRACE: Duration = Duration::from_secs(15);
const METHOD_NOT_FOUND: i64 = -32601;

type BinaryKey = (PathBuf, u64, Option<SystemTime>);

#[derive(Default)]
struct AcpSupport {
    /// Probe results per binary version, so `agy update` is probed again.
    binaries: HashMap<BinaryKey, bool>,
    /// Chats whose conversation `agy acp` could not open. They keep using stream-json.
    failed_sessions: HashSet<String>,
}

fn support() -> std::sync::MutexGuard<'static, AcpSupport> {
    static SUPPORT: OnceLock<Mutex<AcpSupport>> = OnceLock::new();
    SUPPORT
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn binary_key(bin: &Path) -> BinaryKey {
    let meta = std::fs::metadata(bin).ok();
    (
        bin.to_path_buf(),
        meta.as_ref().map_or(0, |m| m.len()),
        meta.and_then(|m| m.modified().ok()),
    )
}

/// An earlier launch proved ACP does not work for this binary or this chat.
fn known_unsupported(bin: &Path, session_id: &str) -> bool {
    let support = support();
    support.failed_sessions.contains(session_id)
        || support.binaries.get(&binary_key(bin)) == Some(&false)
}

/// Whether `bin` serves `agy acp`, probed once per binary version.
fn binary_supports_acp(bin: &Path) -> bool {
    match std::env::var(ACP_ENV).ok().as_deref().map(str::trim) {
        Some("0" | "false" | "off") => return false,
        Some("1" | "true" | "on") => return true,
        _ => {}
    }
    let key = binary_key(bin);
    if let Some(&known) = support().binaries.get(&key) {
        return known;
    }
    let supported = probe_acp_help(bin);
    support().binaries.insert(key, supported);
    supported
}

/// Runs `<bin> acp --help`. A `#!` script is a wrapper or a test stub and is never run: an
/// unexpected invocation would read like a real prompt to it.
fn probe_acp_help(bin: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 2];
    let readable = std::fs::File::open(bin)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok();
    if !readable || &magic == b"#!" {
        return false;
    }
    let Ok(child) = std::process::Command::new(bin)
        .args(["acp", "--help"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return false;
    };
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(PROBE_TIMEOUT) {
        Ok(Ok(out)) => [out.stdout, out.stderr]
            .iter()
            .any(|text| String::from_utf8_lossy(text).contains("Agent Client Protocol")),
        _ => {
            terminate(pid);
            false
        }
    }
}

fn terminate(pid: u32) {
    if pid != 0 {
        let _ = std::process::Command::new("kill")
            .args(["-s", "TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn rpc_request(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string() + "\n"
}

fn rpc_notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string() + "\n"
}

fn rpc_result(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string() + "\n"
}

fn rpc_error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
        + "\n"
}

fn prompt_params(session: &str, text: &str) -> Value {
    json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]})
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
                Some(error) => Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| error.to_string(), String::from)),
                None => Ok(value.get("result").cloned().unwrap_or_default()),
            };
            Incoming::Response { id, result }
        }
        _ => Incoming::Ignored,
    }
}

/// Chats on ACP run with `--dangerously-skip-permissions`, so a permission request should not
/// arrive. If one does, it gets the same answer full access gives.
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

/// A frame the daemon put on an ACP host's `stdin_tx`.
#[derive(Debug, PartialEq)]
enum Frame {
    /// The stream-json user frame every live dispatch writes, sent on as `session/prompt`.
    Prompt(String),
    Interrupt,
    CancelTurn,
    Ignored,
}

fn parse_frame(line: &str) -> Frame {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return Frame::Ignored;
    };
    match value.get("event").and_then(Value::as_str) {
        Some("user") => value
            .pointer("/message/content")
            .and_then(Value::as_str)
            .map_or(Frame::Ignored, |text| Frame::Prompt(text.to_string())),
        Some("interrupt") => Frame::Interrupt,
        Some("cancel_turn") => Frame::CancelTurn,
        _ => Frame::Ignored,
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
    async fn write(&mut self, line: &str) -> std::io::Result<()> {
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await
    }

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
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": {"readTextFile": false, "writeTextFile": false},
                        "terminal": false,
                    },
                    "clientInfo": {"name": "multibotd", "version": env!("CARGO_PKG_VERSION")},
                }),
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

async fn read_acp_lines(stdout: ChildStdout, tx: mpsc::UnboundedSender<Value>) -> Option<String> {
    let mut last_error = None;
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    while stream::read_bounded_line(&mut reader, &mut line).await {
        let raw = String::from_utf8_lossy(&line);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(value) => {
                if let Some(error) = stream::output_error(&value) {
                    last_error = Some(error);
                }
                // Keep draining after the driver stops, so `agy` never blocks on a full pipe.
                let _ = tx.send(value);
            }
            Err(_) => last_error = Some(trimmed.chars().take(2048).collect()),
        }
    }
    last_error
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
                prompt_delivered: false,
            },
            child,
        )?;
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
            history_path,
            text: text.to_string(),
        };
        let driver = tokio::spawn(Arc::clone(self).drive_agy_acp(launch, stdin, stdout, stdin_rx));
        let mgr = Arc::clone(self);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            let mut child = child;
            let (status, stderr, driver) =
                tokio::join!(child.wait(), stream::read_codex_stderr(stderr), driver);
            mgr.report_child_failure(&sid, pid, status, driver.ok().flatten().or(stderr));
            mgr.on_process_exit(&sid, pid);
        });
        Ok(format!("dispatched agy acp (pid {pid})"))
    }

    /// Runs one `agy acp` host: the handshake, then prompts from `frames` and updates from the
    /// agent until either side closes. Returns the last error `agy` reported.
    async fn drive_agy_acp(
        self: Arc<Self>,
        launch: AcpLaunch,
        stdin: ChildStdin,
        stdout: ChildStdout,
        mut frames: mpsc::UnboundedReceiver<String>,
    ) -> Option<String> {
        let (line_tx, mut lines) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_acp_lines(stdout, line_tx));
        let mut link = AcpLink { stdin, next_id: 0 };
        let session = match link.open(&mut lines, &launch).await {
            Ok(session) => session,
            Err(failure) => {
                let reason = {
                    let mut support = support();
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
        if launch.history_path.starts_with(self.home.join(".multibot"))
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
        // The handshake is done once `session/prompt` goes out, so the prompt is delivered.
        let mut in_flight = match link
            .send_request("session/prompt", prompt_params(&session, &launch.text))
            .await
        {
            Ok(id) => {
                self.prompt_delivered(sid, pid);
                Some(id)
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
                            let mut replied = false;
                            for out in acc.feed_update(&update, Some(now_ms())) {
                                replied |= matches!(out, AgyStreamOutput::AssistantMessage(_));
                                self.apply_acp_output(&launch, out);
                            }
                            if replied && in_flight.is_some() && acc.has_open_tools() {
                                self.acp_reply_landed(sid, pid);
                            }
                        }
                        Incoming::Response { id, result } if in_flight == Some(id) => {
                            in_flight = None;
                            cancel_by = None;
                            let (stop_reason, failure) = match result {
                                Ok(done) => (
                                    Some(
                                        done.get("stopReason")
                                            .and_then(Value::as_str)
                                            .unwrap_or("end_turn")
                                            .to_string(),
                                    ),
                                    None,
                                ),
                                Err(err) => (None, Some(err)),
                            };
                            for out in acc.finish_turn(stop_reason.as_deref(), Some(now_ms())) {
                                self.apply_acp_output(&launch, out);
                            }
                            self.finish_room_turn(sid, pid, failure.is_none()
                                && !matches!(stop_reason.as_deref(), Some("cancelled" | "refusal")));
                            self.finish_acp_turn(sid, pid, failure);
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
                    match parse_frame(&frame) {
                        Frame::Prompt(text) => {
                            if let Some(out) = acc.flush(Some(now_ms())) {
                                self.apply_acp_output(&launch, out);
                            }
                            // A turn still open for background work ends with its own
                            // `end_turn`, which no longer matches `in_flight` and is dropped.
                            match link
                                .send_request("session/prompt", prompt_params(&session, &text))
                                .await
                            {
                                Ok(id) => {
                                    in_flight = Some(id);
                                    self.prompt_delivered(sid, pid);
                                }
                                Err(err) => {
                                    last_error = Some(format!("{err:#}"));
                                    break;
                                }
                            }
                        }
                        Frame::Interrupt => {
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
                                self.finish_acp_turn(sid, pid, None);
                            }
                        }
                        // With no turn open, the one Force Send meant already ended and the
                        // forced prompt may be the next frame. That turn must not be cancelled.
                        Frame::CancelTurn if in_flight.is_some() => {
                            let cancel = rpc_notification(
                                "session/cancel",
                                json!({"sessionId": session}),
                            );
                            if link.write(&cancel).await.is_err() {
                                break;
                            }
                        }
                        Frame::CancelTurn | Frame::Ignored => {}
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
    /// over the same process, even while background work keeps running.
    fn finish_acp_turn(self: &Arc<Self>, session_id: &str, pid: u32, failure: Option<String>) {
        self.finish_room_turn(session_id, pid, failure.is_none());
        let matched = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match state
                .active
                .get_mut(session_id)
                .and_then(ActiveSlot::running_mut)
            {
                Some(p) if p.pid == pid && !p.interrupted => {
                    p.busy = false;
                    p.cancelling = None;
                    true
                }
                _ => false,
            }
        };
        if !matched {
            return;
        }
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
        }
        self.notify_session_working(session_id, false);
        self.drain_next_queued(session_id);
    }

    /// The handshake failed, so this prompt goes back to the front of the queue and the drain
    /// relaunches it over stream-json. A launch that was stopped or force-sent over drops it.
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
                let prompt = QueuedPrompt {
                    // This prompt already left the tray before the ACP launch.
                    forcing: true,
                    room: state.room_turns.remove(sid).map(|capture| capture.turn),
                    message_id: format!("q-{}-{}", now_ms(), self.next_seq()),
                    agent: AgentKind::Antigravity,
                    cwd: launch.cwd.clone(),
                    text: launch.text.clone(),
                    options: Some(launch.options.clone()),
                };
                state
                    .queues
                    .entry(sid.clone())
                    .or_default()
                    .push_front(prompt);
                self.persist_queue(&state, sid);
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
