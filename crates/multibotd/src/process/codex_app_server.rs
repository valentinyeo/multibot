//! `codex app-server`: Codex's persistent JSON-RPC 2.0 host, newline-delimited over stdio.
//!
//! `codex exec --json` boots a process per turn and prints only what that turn chooses to
//! report. `codex app-server` keeps one thread warm instead: tools, reasoning, file changes, MCP
//! calls and token usage arrive as notifications, approvals arrive as requests the client
//! answers, and the next prompt goes out on the same process as another `turn/start`.
//!
//! Everything it reports is mirrored into the daemon-owned transcript in the native Codex
//! rollout shapes, so `providers/codex/parser.rs` renders the same cards it renders for a real
//! Codex rollout. Nothing is ever mirrored into `~/.codex/sessions`: that rollout belongs to
//! Codex, which writes it itself.
//!
//! None of this runs while the daemon discovers sessions, reads history or watches a transcript.
//! Every path below is `#[cold] #[inline(never)]`, so the linker keeps this module in the cold
//! text pages instead of faulting it into the 4 KiB hot pages a Pi or Cursor chat touches.

use super::rpc::{
    HostFrame, METHOD_NOT_FOUND, Support, binary_help_prints, binary_key, parse_host_frame,
    read_rpc_lines, rpc_error, rpc_request, support, switch, terminate, without_nulls,
};
use super::*;
use serde_json::Value;
use std::sync::OnceLock;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::time::{Instant, timeout};

/// `0` keeps every Codex chat on `codex exec`. `1` skips the capability probe.
const APP_SERVER_ENV: &str = "MULTIBOT_CODEX_APP_SERVER";
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
const THREAD_TIMEOUT: Duration = Duration::from_secs(90);
const TURN_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a cancelled turn may take to answer before its process is stopped.
const CANCEL_GRACE: Duration = Duration::from_secs(20);

fn app_server_support() -> std::sync::MutexGuard<'static, Support> {
    static SUPPORT: OnceLock<Mutex<Support>> = OnceLock::new();
    support(&SUPPORT)
}

/// An earlier launch proved the app-server protocol does not work for this binary or this chat.
fn known_unsupported(bin: &Path, session_id: &str) -> bool {
    let support = app_server_support();
    support.failed_sessions.contains(session_id)
        || support.binaries.get(&binary_key(bin)) == Some(&false)
}

/// Whether `bin` serves `codex app-server`, probed once per binary version.
#[cold]
#[inline(never)]
fn binary_supports_app_server(bin: &Path) -> bool {
    match switch(APP_SERVER_ENV) {
        Some(false) => return false,
        Some(true) => return true,
        None => {}
    }
    let key = binary_key(bin);
    if let Some(&known) = app_server_support().binaries.get(&key) {
        return known;
    }
    let supported = binary_help_prints(bin, &["app-server", "--help"], "app-server");
    app_server_support().binaries.insert(key, supported);
    supported
}

/// Codex's own knobs for a chat: `(approvalPolicy, sandbox)`.
fn permission_mode(permission: Option<PermissionLevel>) -> (&'static str, &'static str) {
    match permission.unwrap_or(PermissionLevel::FullAccess) {
        PermissionLevel::Ask => ("on-request", "read-only"),
        PermissionLevel::Auto => ("on-request", "workspace-write"),
        PermissionLevel::FullAccess => ("never", "danger-full-access"),
    }
}

fn sandbox_policy(sandbox: &str) -> Value {
    let kind = match sandbox {
        "read-only" => "readOnly",
        "workspace-write" => "workspaceWrite",
        _ => "dangerFullAccess",
    };
    json!({"type": kind})
}

/// One message `codex app-server` wrote to stdout.
#[derive(Debug, PartialEq)]
enum Incoming {
    /// The answer to one of our requests. Ours carry a numeric id; anything else is ignored.
    Response {
        id: u64,
        result: std::result::Result<Value, String>,
    },
    /// Progress the host reports on its own.
    Notification { method: String, params: Value },
    /// A request the host sends the client, such as `item/commandExecution/requestApproval`.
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
        (Some(method), None) => Incoming::Notification {
            method: method.to_string(),
            params: value.get("params").cloned().unwrap_or_default(),
        },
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

enum OpenFailure {
    /// `initialize` failed: this binary does not speak the app-server protocol.
    Initialize(anyhow::Error),
    /// The host speaks it but could not open this chat's thread.
    Session(anyhow::Error),
}

fn thread_id(value: &Value) -> Option<String> {
    value
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .map(String::from)
}

struct CodexLink {
    stdin: ChildStdin,
    next_id: u64,
}

impl CodexLink {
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
            .with_context(|| format!("writing {method} to codex app-server"))?;
        Ok(id)
    }

    /// Sends a request and waits for its answer. What the host reports meanwhile is not lost:
    /// it lands in `deferred` and the driver applies it right after this answer.
    #[cold]
    #[inline(never)]
    async fn call(
        &mut self,
        lines: &mut mpsc::UnboundedReceiver<Value>,
        method: &str,
        params: Value,
        deferred: &mut Vec<Value>,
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
                _ => deferred.push(value),
            }
        }
        Err(anyhow!("codex app-server exited before answering {method}"))
    }

    /// Nothing asks for approval before the first turn, so a request during the handshake is a
    /// feature this daemon does not speak. Answering keeps the host from waiting on it forever.
    #[cold]
    #[inline(never)]
    async fn answer(&mut self, id: &Value, method: &str, _params: &Value) -> Result<()> {
        let line = rpc_error(
            id,
            METHOD_NOT_FOUND,
            &format!("multibotd does not implement {method}"),
        );
        self.write(&line).await.context("answering codex app-server")
    }

    /// `initialize`, then `initialized`, then the thread this chat continues.
    #[cold]
    #[inline(never)]
    async fn open(
        &mut self,
        lines: &mut mpsc::UnboundedReceiver<Value>,
        launch: &CodexLaunch,
        deferred: &mut Vec<Value>,
    ) -> std::result::Result<String, OpenFailure> {
        timeout(
            INIT_TIMEOUT,
            self.call(
                lines,
                "initialize",
                json!({"clientInfo": {
                    "name": "multibotd",
                    "title": "Multibot",
                    "version": env!("CARGO_PKG_VERSION"),
                }}),
                deferred,
            ),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow!("initialize timed out")))
        .and_then(|init| {
            init.is_object()
                .then_some(init)
                .ok_or_else(|| anyhow!("initialize returned no server info"))
        })
        .map_err(OpenFailure::Initialize)?;
        self.write("{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n")
            .await
            .context("acknowledging codex app-server")
            .map_err(OpenFailure::Initialize)?;
        let cwd = launch.cwd.clone();
        let model = launch.model.clone();
        let approval = launch.approval;
        let sandbox = launch.sandbox;
        if let Some(thread) = launch.thread.clone() {
            let params = without_nulls(json!({
                "threadId": thread,
                "cwd": cwd,
                "model": model,
                "approvalPolicy": approval,
                "sandbox": sandbox,
                // The chat already shows what those turns did. Replaying them as notifications
                // would render every card twice.
                "excludeTurns": true,
            }));
            let resumed = timeout(
                THREAD_TIMEOUT,
                self.call(lines, "thread/resume", params, deferred),
            )
            .await
            .unwrap_or_else(|_| Err(anyhow!("thread/resume timed out")))
            .map_err(OpenFailure::Session)?;
            return Ok(thread_id(&resumed).unwrap_or(thread));
        }
        let params = without_nulls(json!({
            "cwd": cwd,
            "model": model,
            "approvalPolicy": approval,
            "sandbox": sandbox,
        }));
        let started = timeout(THREAD_TIMEOUT, self.call(lines, "thread/start", params, deferred))
            .await
            .unwrap_or_else(|_| Err(anyhow!("thread/start timed out")))
            .map_err(OpenFailure::Session)?;
        thread_id(&started)
            .ok_or_else(|| OpenFailure::Session(anyhow!("thread/start returned no thread id")))
    }

    /// `turn/start` answers at once with the turn it began; the work arrives as notifications.
    #[cold]
    #[inline(never)]
    async fn start_turn(
        &mut self,
        lines: &mut mpsc::UnboundedReceiver<Value>,
        launch: &CodexLaunch,
        thread: &str,
        text: &str,
        deferred: &mut Vec<Value>,
    ) -> Result<Option<String>> {
        let started = timeout(
            TURN_TIMEOUT,
            self.call(lines, "turn/start", turn_params(launch, thread, text), deferred),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow!("turn/start timed out")))?;
        Ok(started
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(String::from))
    }

    /// `turn/interrupt` cancels the open turn and keeps the host warm for the forced prompt.
    #[cold]
    #[inline(never)]
    async fn interrupt_turn(&mut self, thread: &str, turn: Option<&str>) -> Result<()> {
        let Some(turn) = turn else {
            return Ok(());
        };
        self.send_request("turn/interrupt", json!({"threadId": thread, "turnId": turn}))
            .await
            .map(|_| ())
    }
}

/// Replaces a Codex thread's durable history with the turns before `before_turn_id`, over a
/// one-shot `codex app-server`. Files the dropped turns changed stay as they are.
#[cold]
#[inline(never)]
pub(super) async fn revert_thread(bin: &Path, thread: &str, before_turn_id: &str) -> Result<()> {
    let probe = bin.to_path_buf();
    if !tokio::task::spawn_blocking(move || binary_supports_app_server(&probe))
        .await
        .unwrap_or(false)
    {
        return Err(anyhow!("this codex has no app-server"));
    }
    let mut cmd = Command::new(bin);
    platform::apply_no_window(&mut cmd);
    cmd.kill_on_drop(true)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = spawn_with_retry(&mut cmd)
        .with_context(|| format!("spawning {} app-server", bin.display()))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(anyhow!("failed to capture codex app-server stdio"));
    };
    let (tx, mut lines) = mpsc::unbounded_channel();
    let reader = tokio::spawn(read_rpc_lines(stdout, tx));
    let mut link = CodexLink { stdin, next_id: 0 };
    let mut deferred = Vec::new();
    let result = timeout(THREAD_TIMEOUT, async {
        link.call(
            &mut lines,
            "initialize",
            json!({"clientInfo": {
                "name": "multibotd",
                "title": "Multibot",
                "version": env!("CARGO_PKG_VERSION"),
            }}),
            &mut deferred,
        )
        .await?;
        link.write("{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n")
            .await
            .context("acknowledging codex app-server")?;
        link.call(
            &mut lines,
            "thread/resume",
            json!({"threadId": thread, "excludeTurns": true}),
            &mut deferred,
        )
        .await?;
        link.call(
            &mut lines,
            "thread/revert",
            json!({"threadId": thread, "beforeTurnId": before_turn_id}),
            &mut deferred,
        )
        .await
        .map(|_| ())
    })
    .await
    .unwrap_or_else(|_| Err(anyhow!("codex app-server timed out")));
    drop(link);
    let _ = child.start_kill();
    let _ = child.wait().await;
    reader.abort();
    result
}

#[cold]
#[inline(never)]
fn turn_params(launch: &CodexLaunch, thread: &str, text: &str) -> Value {
    without_nulls(json!({
        "threadId": thread,
        "input": [{"type": "text", "text": text}],
        "cwd": launch.cwd,
        "model": launch.model,
        "effort": launch.effort,
        "approvalPolicy": launch.approval,
        "sandboxPolicy": sandbox_policy(launch.sandbox),
    }))
}

struct CodexLaunch {
    session_id: String,
    pid: u32,
    bin: PathBuf,
    cwd: Option<String>,
    /// The native thread this chat continues, if it already has one.
    thread: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    approval: &'static str,
    sandbox: &'static str,
    options: SessionOptions,
    history_path: PathBuf,
    /// The transcript is daemon-owned, so this driver writes it. Codex rolls its own otherwise.
    owned: bool,
    text: String,
}

/// What one host message changed about the turn.
enum CodexEffect {
    TurnStarted(String),
    TurnFinished {
        ok: bool,
        detail: Option<String>,
    },
    /// An assistant message completed, which a room turn posts as its reply.
    Assistant(String),
    Error(String),
    None,
}

#[cold]
#[inline(never)]
fn apply_codex_notification(launch: &CodexLaunch, method: &str, params: &Value) -> CodexEffect {
    match method {
        "turn/started" => params
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map_or(CodexEffect::None, |id| CodexEffect::TurnStarted(id.into())),
        "turn/completed" => {
            let status = params
                .pointer("/turn/status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let detail = params
                .pointer("/turn/error/message")
                .and_then(Value::as_str)
                .filter(|message| !message.trim().is_empty())
                .map(|message| message.chars().take(2048).collect::<String>());
            if launch.owned {
                mirror_turn_end(&launch.history_path, status);
            }
            CodexEffect::TurnFinished {
                ok: status != "failed",
                detail,
            }
        }
        "item/started" => {
            if launch.owned {
                let _ = mirror_item(&launch.history_path, params, true);
            }
            CodexEffect::None
        }
        "item/completed" => {
            if !launch.owned {
                return CodexEffect::None;
            }
            match mirror_item(&launch.history_path, params, false) {
                Some(text) => CodexEffect::Assistant(text),
                None => CodexEffect::None,
            }
        }
        "turn/plan/updated" => {
            if launch.owned {
                mirror_plan(&launch.history_path, params);
            }
            CodexEffect::None
        }
        "thread/tokenUsage/updated" => {
            if launch.owned {
                mirror_token_usage(&launch.history_path, params);
            }
            CodexEffect::None
        }
        "error" => params
            .pointer("/error/message")
            .and_then(Value::as_str)
            .filter(|message| !message.trim().is_empty())
            .map_or(CodexEffect::None, |message| {
                CodexEffect::Error(message.chars().take(2048).collect())
            }),
        _ => CodexEffect::None,
    }
}

#[cold]
#[inline(never)]
pub(super) fn codex_rfc3339_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn timestamped_row(mut row: Value) -> Value {
    if let Some(object) = row.as_object_mut() {
        object.insert("timestamp".to_string(), Value::String(codex_rfc3339_now()));
    }
    row
}

fn function_call_row(name: &str, call_id: &str, arguments: &Value) -> Value {
    let arguments = match arguments {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    timestamped_row(json!({"type":"response_item", "payload":{
        "type":"function_call", "name":name, "call_id":call_id, "arguments":arguments}}))
}

#[cold]
#[inline(never)]
fn function_call_output_row(call_id: &str, output: &str) -> Value {
    timestamped_row(json!({"type":"response_item", "payload":{
        "type":"function_call_output", "call_id":call_id, "output":output}}))
}

#[cold]
#[inline(never)]
fn reasoning_summary(item: &Value) -> String {
    let parts = |key: &str| {
        item.get(key)
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| {
                        part.get("text").and_then(Value::as_str).or_else(|| part.as_str())
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    let summary = parts("summary");
    if summary.trim().is_empty() {
        parts("content")
    } else {
        summary
    }
}

/// The command's output with Codex's own exit line, so the parser reads a failure as one.
#[cold]
#[inline(never)]
fn command_output(item: &Value) -> String {
    let aggregated = item
        .get("aggregatedOutput")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match item.get("exitCode").and_then(Value::as_i64) {
        Some(code) if code != 0 => format!("{aggregated}\nProcess exited with code {code}"),
        _ => aggregated.to_string(),
    }
}

/// The file changes as one `apply_patch` input, the shape the transcript parser turns into a
/// diff card.
#[cold]
#[inline(never)]
fn apply_patch_input(item: &Value) -> String {
    let mut patch = String::new();
    for change in item
        .get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let path = change
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("file");
        let header = match change.get("kind").and_then(Value::as_str) {
            Some("add") => "*** Add File: ",
            Some("delete") => "*** Delete File: ",
            _ => "*** Update File: ",
        };
        patch.push_str("*** Begin Patch\n");
        patch.push_str(header);
        patch.push_str(path);
        patch.push('\n');
        if let Some(diff) = change.get("diff").and_then(Value::as_str) {
            patch.push_str(diff);
            if !diff.ends_with('\n') {
                patch.push('\n');
            }
        }
        patch.push_str("*** End Patch\n");
    }
    crate::providers::cap_chars(&patch, crate::providers::MAX_TOOL_DETAIL_CHARS)
}

#[cold]
#[inline(never)]
fn mcp_output(item: &Value) -> String {
    let body = match item.get("error").filter(|error| !error.is_null()) {
        Some(error) => json!({"error": error}),
        None => item.get("result").cloned().unwrap_or(Value::Null),
    };
    crate::providers::cap_chars(
        &crate::providers::tool_text(&body),
        crate::providers::MAX_TOOL_DETAIL_CHARS,
    )
}

/// Mirrors one `item/started` or `item/completed` thread item as the native rollout records the
/// transcript parser already understands. Returns an assistant message's text.
#[cold]
#[inline(never)]
pub(super) fn mirror_item(history_path: &Path, params: &Value, started: bool) -> Option<String> {
    let item = params.get("item")?;
    let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    // A tool call pairs its start row with its completion row by id, so one without an id never
    // pairs. Messages, reasoning and searches stand alone, and Codex often sends them id-less.
    if id.is_empty() && matches!(kind, "commandExecution" | "fileChange" | "mcpToolCall") {
        return None;
    }
    match (kind, started) {
        ("agentMessage", false) => {
            let text = item.get("text").and_then(Value::as_str).unwrap_or_default();
            if text.trim().is_empty() {
                return None;
            }
            append_history_record(
                history_path,
                &timestamped_row(json!({"type":"response_item", "payload": without_nulls(json!({
                    "type":"message", "role":"assistant",
                    "id": (!id.is_empty()).then_some(id),
                    "content":[{"type":"output_text", "text":text}]}))})),
            )
            .ok()?;
            Some(text.to_string())
        }
        ("reasoning", false) => {
            let summary = reasoning_summary(item);
            if summary.trim().is_empty() {
                return None;
            }
            append_history_record(
                history_path,
                &timestamped_row(json!({"type":"response_item", "payload": without_nulls(json!({
                    "type":"reasoning",
                    "id": (!id.is_empty()).then_some(id),
                    "summary":[{"type":"summary_text", "text":summary}]}))})),
            )
            .ok()?;
            None
        }
        ("commandExecution", true) => {
            let arguments = json!({
                "command": item.get("command").and_then(Value::as_str).unwrap_or_default(),
                "cwd": item.get("cwd"),
            });
            append_history_record(history_path, &function_call_row("exec_command", id, &arguments))
                .ok()?;
            None
        }
        ("commandExecution", false) => {
            append_history_record(
                history_path,
                &function_call_output_row(id, &command_output(item)),
            )
            .ok()?;
            None
        }
        // A file change only becomes a diff once it completed: its `changes` arrive then.
        ("fileChange", false) => {
            append_history_record(
                history_path,
                &timestamped_row(json!({"type":"response_item", "payload":{
                    "type":"custom_tool_call", "name":"apply_patch", "call_id":id,
                    "input":apply_patch_input(item)}})),
            )
            .ok()?;
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("completed");
            append_history_record(history_path, &function_call_output_row(id, status)).ok()?;
            None
        }
        ("mcpToolCall", true) => {
            let server = item.get("server").and_then(Value::as_str).unwrap_or("mcp");
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
            let arguments = item.get("arguments").cloned().unwrap_or(Value::Null);
            append_history_record(
                history_path,
                &function_call_row(&format!("{server}.{tool}"), id, &arguments),
            )
            .ok()?;
            None
        }
        ("mcpToolCall", false) => {
            append_history_record(history_path, &function_call_output_row(id, &mcp_output(item)))
                .ok()?;
            None
        }
        ("webSearch", false) => {
            let query = item
                .get("query")
                .and_then(Value::as_str)
                .or_else(|| item.pointer("/action/query").and_then(Value::as_str))
                .unwrap_or_default();
            if query.trim().is_empty() {
                return None;
            }
            append_history_record(
                history_path,
                &timestamped_row(json!({"type":"response_item", "payload":{
                    "type":"web_search_call", "status":"completed",
                    "action":{"type":"search", "query":query}}})),
            )
            .ok()?;
            None
        }
        _ => None,
    }
}

#[cold]
#[inline(never)]
pub(super) fn mirror_plan(history_path: &Path, params: &Value) {
    let steps: Vec<Value> = params
        .get("plan")
        .and_then(Value::as_array)
        .map(|steps| {
            steps
                .iter()
                .filter_map(|step| {
                    let text = step.get("step").and_then(Value::as_str)?.trim();
                    if text.is_empty() {
                        return None;
                    }
                    let status = match step.get("status").and_then(Value::as_str) {
                        Some("completed") => "completed",
                        Some("inProgress") => "in_progress",
                        _ => "pending",
                    };
                    Some(json!({"step": text, "status": status}))
                })
                .collect()
        })
        .unwrap_or_default();
    if steps.is_empty() {
        return;
    }
    let call_id = format!("plan-{}", now_ms());
    let arguments = json!({"plan": steps});
    let _ = append_history_record(history_path, &function_call_row("update_plan", &call_id, &arguments));
    let _ = append_history_record(history_path, &function_call_output_row(&call_id, "Plan updated"));
}

#[cold]
#[inline(never)]
fn token_breakdown(usage: Option<&Value>) -> Value {
    let count = |key: &str| {
        usage
            .and_then(|usage| usage.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    json!({
        "input_tokens": count("inputTokens"),
        "cached_input_tokens": count("cachedInputTokens"),
        "output_tokens": count("outputTokens"),
        "reasoning_output_tokens": count("reasoningOutputTokens"),
        "total_tokens": count("totalTokens"),
    })
}

#[cold]
#[inline(never)]
pub(super) fn mirror_token_usage(history_path: &Path, params: &Value) {
    let usage = params.get("tokenUsage").unwrap_or(&Value::Null);
    let _ = append_history_record(
        history_path,
        &json!({"type":"event_msg", "payload":{"type":"token_count", "info":{
            "total_token_usage": token_breakdown(usage.get("total")),
            "last_token_usage": token_breakdown(usage.get("last")),
            "model_context_window": usage.get("modelContextWindow"),
        }}}),
    );
}

/// Closes the turn in the transcript, so an archived chat is not left reading as "working".
#[cold]
#[inline(never)]
pub(super) fn mirror_turn_end(history_path: &Path, status: &str) {
    let kind = match status {
        "interrupted" | "failed" => "turn_aborted",
        _ => "turn_completed",
    };
    let _ = append_history_record(
        history_path,
        &json!({"type":"event_msg", "payload":{"type":kind}}),
    );
}

impl ProcessManager {
    /// Whether this Codex launch should try `codex app-server` first.
    pub(super) fn codex_app_server_enabled(&self, bin: &Path, session_id: &str) -> bool {
        if known_unsupported(bin, session_id) {
            return false;
        }
        #[cfg(test)]
        if let Some(force) = *self
            .test_codex_app_server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
        {
            return force;
        }
        binary_supports_app_server(bin)
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn launch_codex_app_server(
        self: &Arc<Self>,
        session_id: &str,
        bin: &Path,
        cwd: Option<&str>,
        text: &str,
        options: Option<&SessionOptions>,
        thread: Option<String>,
        history_path: PathBuf,
        token: u64,
    ) -> Result<String> {
        let mut cmd = Command::new(bin);
        platform::apply_no_window(&mut cmd);
        cmd.kill_on_drop(true);
        cmd.env("MULTIBOT_SESSION_ID", session_id)
            .env("MULTIBOT_BIN", self.multibot_bin())
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = cwd.filter(|dir| !dir.trim().is_empty()) {
            cmd.current_dir(dir);
        }
        let mut child = spawn_with_retry(&mut cmd)
            .with_context(|| format!("spawning {} app-server", bin.display()))?;
        let pid = child.id().unwrap_or(0);
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.start_kill();
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            return Err(anyhow!("failed to capture codex app-server stdio"));
        };
        let options = options.cloned().unwrap_or_default();
        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<String>();
        let child = self.promote_child(
            session_id,
            AgentKind::Codex,
            token,
            ActiveProcess {
                options: options.clone(),
                pid,
                cwd: cwd.map(String::from),
                source_path: history_path.clone(),
                stdin_tx: Some(stdin_tx),
                busy: true,
                // The host reads stdin from boot; turns arrive as their own requests.
                awaiting_result: false,
                interrupted: false,
                acp: true,
                cancelling: None,
                idle_since: None,
                prompt_delivered: false,
            },
            child,
        )?;
        let (approval, sandbox) = permission_mode(options.permission);
        let launch = CodexLaunch {
            session_id: session_id.to_string(),
            pid,
            bin: bin.to_path_buf(),
            cwd: cwd.map(String::from),
            thread,
            model: options.model.clone(),
            effort: options.effort.map(|effort| effort_value(effort, true).to_string()),
            approval,
            sandbox,
            options,
            owned: history_path.starts_with(self.home.join(".multibot")),
            history_path,
            text: text.to_string(),
        };
        let driver = tokio::spawn(Arc::clone(self).drive_codex_app_server(launch, stdin, stdout, stdin_rx));
        let mgr = Arc::clone(self);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            let mut child = child;
            let (status, stderr, driver) =
                tokio::join!(child.wait(), stream::read_codex_stderr(stderr), driver);
            mgr.report_child_failure(&sid, pid, status, driver.ok().flatten().or(stderr));
            mgr.on_process_exit(&sid, pid);
        });
        Ok(format!("dispatched codex app-server (pid {pid})"))
    }

    /// Runs one `codex app-server` host: the handshake, then prompts from `frames` and progress
    /// from the host until either side closes. Returns the last error Codex reported.
    #[cold]
    #[inline(never)]
    async fn drive_codex_app_server(
        self: Arc<Self>,
        launch: CodexLaunch,
        stdin: ChildStdin,
        stdout: ChildStdout,
        mut frames: mpsc::UnboundedReceiver<String>,
    ) -> Option<String> {
        let (line_tx, mut lines) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_rpc_lines(stdout, line_tx));
        let mut link = CodexLink { stdin, next_id: 0 };
        let mut deferred: Vec<Value> = Vec::new();
        let thread = match link.open(&mut lines, &launch, &mut deferred).await {
            Ok(thread) => thread,
            Err(failure) => {
                let reason = {
                    let mut support = app_server_support();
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
                self.fall_back_to_codex_exec(&launch, &reason);
                return None;
            }
        };
        let sid = launch.session_id.as_str();
        let pid = launch.pid;
        self.apply_codex_thread(&launch, &thread);
        let mut active_turn: Option<String> = None;
        let mut cancel_by: Option<Instant> = None;
        let mut last_error = None;
        // The handshake already reported `thread/started` and account state.
        for value in std::mem::take(&mut deferred) {
            self.handle_codex_incoming(&launch, &value, &mut active_turn, &mut cancel_by);
        }
        match link
            .start_turn(&mut lines, &launch, &thread, &launch.text, &mut deferred)
            .await
        {
            Ok(turn) => {
                active_turn = turn;
                self.prompt_delivered(sid, pid);
            }
            Err(err) => last_error = Some(format!("{err:#}")),
        }
        while last_error.is_none() {
            for value in std::mem::take(&mut deferred) {
                if let Some(error) =
                    self.handle_codex_incoming(&launch, &value, &mut active_turn, &mut cancel_by)
                {
                    last_error = Some(error);
                }
            }
            if last_error.is_some() {
                break;
            }
            tokio::select! {
                incoming = lines.recv() => {
                    let Some(value) = incoming else { break };
                    if let Some(error) = self.handle_codex_incoming(&launch, &value, &mut active_turn, &mut cancel_by) {
                        last_error = Some(error);
                    }
                }
                frame = frames.recv() => {
                    // The daemon dropped this host: an option change, shutdown or failed send.
                    let Some(frame) = frame else { break };
                    match parse_host_frame(&frame) {
                        HostFrame::Prompt(text) => {
                            match link
                                .start_turn(&mut lines, &launch, &thread, &text, &mut deferred)
                                .await
                            {
                                Ok(turn) => {
                                    if turn.is_some() {
                                        active_turn = turn;
                                    }
                                    self.prompt_delivered(sid, pid);
                                }
                                Err(err) => {
                                    last_error = Some(format!("{err:#}"));
                                    break;
                                }
                            }
                        }
                        HostFrame::Interrupt => {
                            if link
                                .interrupt_turn(&thread, active_turn.as_deref())
                                .await
                                .is_err()
                            {
                                break;
                            }
                            if active_turn.is_some() {
                                cancel_by = Some(Instant::now() + CANCEL_GRACE);
                            } else {
                                self.finish_codex_turn(&launch, true, None);
                            }
                        }
                        // With no turn open the one Force Send meant already ended and the
                        // forced prompt may be the next frame. That turn must not be cancelled.
                        HostFrame::CancelTurn if active_turn.is_some() => {
                            if link
                                .interrupt_turn(&thread, active_turn.as_deref())
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        HostFrame::Reply(message) => {
                            let line = message.to_string() + "\n";
                            if link.write(&line).await.is_err() {
                                break;
                            }
                        }
                        HostFrame::CancelTurn | HostFrame::Ignored => {}
                    }
                }
                _ = tokio::time::sleep_until(cancel_by.unwrap_or_else(Instant::now)),
                    if cancel_by.is_some() =>
                {
                    terminate(pid);
                    break;
                }
            }
        }
        drop(link);
        // A child that inherited the host's stdout could keep the pipe open after it exits.
        let reader_error = timeout(Duration::from_secs(5), reader)
            .await
            .ok()
            .and_then(|joined| joined.ok())
            .flatten();
        last_error.or(reader_error)
    }

    /// Applies one message from the host. Returns an error when the turn failed.
    #[cold]
    #[inline(never)]
    fn handle_codex_incoming(
        self: &Arc<Self>,
        launch: &CodexLaunch,
        value: &Value,
        active_turn: &mut Option<String>,
        cancel_by: &mut Option<Instant>,
    ) -> Option<String> {
        match parse_incoming(value) {
            Incoming::Notification { method, params } => {
                match apply_codex_notification(launch, &method, &params) {
                    CodexEffect::TurnStarted(id) => {
                        *active_turn = Some(id);
                        None
                    }
                    CodexEffect::TurnFinished { ok, detail } => {
                        *active_turn = None;
                        *cancel_by = None;
                        self.finish_codex_turn(launch, ok, detail);
                        None
                    }
                    CodexEffect::Assistant(text) => {
                        self.room_text(&launch.session_id, launch.pid, &text);
                        None
                    }
                    CodexEffect::Error(error) => Some(error),
                    CodexEffect::None => None,
                }
            }
            Incoming::Request {
                id,
                method,
                params,
            } => {
                self.publish_codex_permission(&launch.session_id, launch.pid, &id, &method, &params);
                None
            }
            Incoming::Response { .. } | Incoming::Ignored => None,
        }
    }

    /// Records the thread this chat now continues and opens its transcript.
    #[cold]
    #[inline(never)]
    fn apply_codex_thread(&self, launch: &CodexLaunch, thread: &str) {
        let _ = MetadataStore::update(&self.home, |meta| {
            let entry = meta.sessions.entry(launch.session_id.clone()).or_default();
            entry.native_session_id = Some(thread.to_string());
            entry.updated_at_ms = now_ms();
        });
        if !launch.owned {
            return;
        }
        // Same parity as `dispatch.rs`: a chat left on "host default" records the model and
        // effort `~/.codex/config.toml` will actually run, not a blank.
        let (cfg_model, cfg_effort) = crate::continuity::codex_config_defaults(&self.home);
        let turn_model = launch.model.as_deref().or(cfg_model.as_deref());
        let turn_effort = launch.effort.as_deref().or(cfg_effort.as_deref());
        let _ = append_history_record(
            &launch.history_path,
            &json!({"type":"turn_context", "payload": without_nulls(json!({
                "cwd": launch.cwd,
                "model": turn_model,
                "effort": turn_effort,
            }))}),
        );
        if let Err(err) = append_codex_user_row(&launch.history_path, &launch.text) {
            eprintln!(
                "failed to record the Codex prompt for {}: {err:#}",
                launch.session_id
            );
        }
    }

    /// A `turn/completed` notification answered: the chat is idle and its next queued prompt
    /// goes out over the same warm host as another `turn/start`.
    #[cold]
    #[inline(never)]
    fn finish_codex_turn(self: &Arc<Self>, launch: &CodexLaunch, ok: bool, detail: Option<String>) {
        let (sid, pid) = (launch.session_id.as_str(), launch.pid);
        let matched = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match state.active.get_mut(sid).and_then(ActiveSlot::running_mut) {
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
        self.finish_room_turn(sid, pid, ok);
        self.record_turn_outcome(sid, pid, ok, detail.as_deref().unwrap_or(""));
        if let Some(detail) = detail {
            let _ = self.out_tx.send(ServerEvent::PromptStatus {
                session_id: sid.into(),
                message_id: String::new(),
                status: "failed".into(),
                detail: format!("Codex turn failed: {detail}"),
                preview: None,
            });
        }
        self.notify_session_working(sid, false);
        self.drain_next_queued(sid);
    }

    /// The handshake failed, so this prompt goes back to the front of the queue and the drain
    /// relaunches it over `codex exec`. A launch that was stopped or force-sent over drops it.
    #[cold]
    #[inline(never)]
    fn fall_back_to_codex_exec(self: &Arc<Self>, launch: &CodexLaunch, reason: &str) {
        let sid = &launch.session_id;
        eprintln!("codex app-server unavailable for {sid}, using codex exec: {reason}");
        let interrupted = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let interrupted = match state.active.get(sid).and_then(ActiveSlot::running) {
                Some(p) if p.pid == launch.pid => p.interrupted || p.cancelling.is_some(),
                _ => return,
            };
            state.active.remove(sid);
            if !interrupted {
                let prompt = QueuedPrompt {
                    // This prompt already left the tray before the app-server launch.
                    forcing: true,
                    acp_retried: false,
                    room: state.room_turns.remove(sid).map(|capture| capture.turn),
                    message_id: format!("q-{}-{}", now_ms(), self.next_seq()),
                    agent: AgentKind::Codex,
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
#[path = "codex_app_server_tests.rs"]
mod tests;
