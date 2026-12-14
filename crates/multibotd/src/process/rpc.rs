//! Pieces shared by the daemon's persistent JSON-RPC hosts (`agy acp`, `codex app-server`).
//!
//! Both speak newline-delimited JSON-RPC 2.0 over a child's stdin/stdout, both take the same
//! daemon control frames, both are probed once per binary version, and both are stopped the same
//! way when a driver hangs.
//!
//! Nothing here runs while the daemon discovers sessions, reads history or watches a transcript,
//! so every entry point is `#[cold] #[inline(never)]`. The linker then places this module in the
//! cold text pages, and the 4 KiB hot pages a Pi or Cursor chat faults in stay free of it.

use super::*;
use serde_json::Value;
use std::sync::{MutexGuard, OnceLock};
use tokio::process::ChildStdout;

pub(super) const METHOD_NOT_FOUND: i64 = -32601;
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// A binary paired with the version stamp of its file, so an agent upgrade is probed again.
pub(super) type BinaryKey = (PathBuf, u64, Option<SystemTime>);

#[cold]
#[inline(never)]
pub(super) fn binary_key(bin: &Path) -> BinaryKey {
    let meta = std::fs::metadata(bin).ok();
    (
        bin.to_path_buf(),
        meta.as_ref().map_or(0, |m| m.len()),
        meta.and_then(|m| m.modified().ok()),
    )
}

#[cold]
#[inline(never)]
pub(super) fn rpc_request(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string() + "\n"
}

#[cold]
#[inline(never)]
pub(super) fn rpc_notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string() + "\n"
}

#[cold]
#[inline(never)]
pub(super) fn rpc_result(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string() + "\n"
}

#[cold]
#[inline(never)]
pub(super) fn rpc_error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
        + "\n"
}

/// Drops `null` members, so a request only carries the options the caller really chose.
#[cold]
#[inline(never)]
pub(super) fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, member)| !member.is_null())
                .collect(),
        ),
        other => other,
    }
}

/// Runs `<bin> <args>` and reports whether its output prints `needle`. A `#!` script is a
/// wrapper or a test stub and is never run: an unexpected invocation would read like a real
/// prompt to it.
#[cold]
#[inline(never)]
pub(super) fn binary_help_prints(bin: &Path, args: &[&str], needle: &str) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 2];
    let readable = std::fs::File::open(bin)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok();
    if !readable || &magic == b"#!" {
        return false;
    }
    let Ok(child) = std::process::Command::new(bin)
        .args(args)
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
            .any(|text| String::from_utf8_lossy(text).contains(needle)),
        _ => {
            terminate(pid);
            false
        }
    }
}

#[cold]
#[inline(never)]
pub(super) fn terminate(pid: u32) {
    if pid != 0 {
        let _ = std::process::Command::new("kill")
            .args(["-s", "TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Reads one JSON value per stdout line into `tx` until the host closes its stdout.
///
/// Draining never stops early: a host whose driver gave up must still be able to write, or it
/// blocks on a full pipe forever. Returns the last line that was not JSON or carried an error.
#[cold]
#[inline(never)]
pub(super) async fn read_rpc_lines(
    stdout: ChildStdout,
    tx: mpsc::UnboundedSender<Value>,
) -> Option<String> {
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
                let _ = tx.send(value);
            }
            Err(_) => last_error = Some(trimmed.chars().take(2048).collect()),
        }
    }
    last_error
}

/// One capability answer per binary version, plus the chats a host could not open.
#[derive(Default)]
pub(super) struct Support {
    pub(super) binaries: HashMap<BinaryKey, bool>,
    pub(super) failed_sessions: HashSet<String>,
}

/// The process-wide support registry a driver keeps in its own `OnceLock`.
#[cold]
#[inline(never)]
pub(super) fn support(lock: &'static OnceLock<Mutex<Support>>) -> MutexGuard<'static, Support> {
    lock.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Reads a `MULTIBOT_*` switch: `Some(false)` turns the host off, `Some(true)` skips the probe.
#[cold]
#[inline(never)]
pub(super) fn switch(name: &str) -> Option<bool> {
    match std::env::var(name).ok().as_deref().map(str::trim) {
        Some("0" | "false" | "off") => Some(false),
        Some("1" | "true" | "on") => Some(true),
        _ => None,
    }
}

/// A frame the daemon put on a persistent host's `stdin_tx`.
#[derive(Debug, PartialEq)]
pub(super) enum HostFrame {
    /// The stream-json user frame every live dispatch writes, sent on as the host's own prompt.
    Prompt(String),
    /// Stop the host.
    Interrupt,
    /// Cancel the open turn and keep the host warm for the forced prompt that follows.
    CancelTurn,
    /// One JSON-RPC answer the daemon composed, such as an approval decision.
    Reply(Value),
    Ignored,
}

#[cold]
#[inline(never)]
pub(super) fn parse_host_frame(line: &str) -> HostFrame {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return HostFrame::Ignored;
    };
    match value.get("event").and_then(Value::as_str) {
        Some("user") => value
            .pointer("/message/content")
            .and_then(Value::as_str)
            .map_or(HostFrame::Ignored, |text| HostFrame::Prompt(text.to_string())),
        Some("interrupt") => HostFrame::Interrupt,
        Some("cancel_turn") => HostFrame::CancelTurn,
        Some("rpc") => match value.get("message") {
            Some(Value::Object(_)) => HostFrame::Reply(value["message"].clone()),
            _ => HostFrame::Ignored,
        },
        _ => HostFrame::Ignored,
    }
}

/// Composes the daemon frame that hands `message` to a host's driver as a bare JSON-RPC line.
#[cold]
#[inline(never)]
pub(super) fn reply_frame(message: Value) -> String {
    json!({"event": "rpc", "message": message}).to_string() + "\n"
}
