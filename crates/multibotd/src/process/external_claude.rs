//! Dissolving a Claude chat also stops the `claude` CLI that owns it, even when that CLI was
//! started outside Multibot.
//!
//! Claude Code publishes `<pid>.json` under `~/.claude/sessions` with the session id it is
//! running. Signalling a pid from that file alone would be unsafe, because a recycled pid can
//! belong to an unrelated program, so the argv is checked first. The transcript is never
//! touched here.

use super::*;
use serde_json::Value;

/// Whether `pid` looks like the Claude CLI for `session_id`.
///
/// Linux only: `/proc/<pid>/cmdline` is the only source that can prove the program identity.
/// An unreadable entry (already gone, or another user's process) is never signalled.
#[cfg(target_os = "linux")]
fn pid_runs_claude(pid: u32) -> bool {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    cmdline_runs_claude(&raw)
}

/// Whether a NUL-separated `/proc/<pid>/cmdline` names the Claude CLI.
#[cfg(target_os = "linux")]
pub(super) fn cmdline_runs_claude(raw: &[u8]) -> bool {
    raw.split(|byte| *byte == 0)
        .filter_map(|arg| std::str::from_utf8(arg).ok())
        .any(|arg| arg.to_ascii_lowercase().contains("claude"))
}

#[cfg(not(target_os = "linux"))]
fn pid_runs_claude(_pid: u32) -> bool {
    false
}

/// Reads the `sessionId` and `pid` a Claude session file declares.
fn claude_session_owner(value: &Value) -> Option<(String, u32)> {
    let session_id = value
        .get("sessionId")
        .or_else(|| value.get("session_id"))
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?
        .to_string();
    let pid = value
        .get("pid")
        .and_then(|pid| pid.as_u64().or_else(|| pid.as_str()?.parse().ok()))
        .filter(|pid| *pid > 0 && *pid <= u32::MAX as u64)? as u32;
    Some((session_id, pid))
}

/// Every pid that claims to run `session_id` in `~/.claude/sessions`, with the process start time
/// Claude published for it. The files can be stale, so callers must still prove the process.
pub(super) fn claude_session_pids(home: &Path, session_id: &str) -> Vec<(u32, Option<u64>)> {
    if !harness_rename::is_safe_session_id(session_id) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(home.join(".claude/sessions")) else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        let Some((owner, pid)) = claude_session_owner(&value) else {
            continue;
        };
        if owner != session_id || pid == std::process::id() {
            continue;
        }
        let start = value
            .get("procStart")
            .and_then(|start| start.as_u64().or_else(|| start.as_str()?.parse().ok()));
        pids.push((pid, start));
    }
    pids
}

impl ProcessManager {
    /// Sends `SIGTERM` to `pid`, waits up to a second, then escalates to `SIGKILL` (or `taskkill` on Windows).
    async fn terminate_pid(pid: u32) {
        platform::terminate_pid_graceful(pid, Duration::from_secs(1)).await;
    }

    /// Stops every external `claude` process that owns `session_id`. Errors stay non-fatal.
    pub(super) async fn stop_external_claude_processes(&self, session_id: &str) {
        for (pid, _) in claude_session_pids(&self.home, session_id) {
            // A recycled pid must never be signalled, so prove the program first.
            if !pid_runs_claude(pid) {
                continue;
            }
            Self::terminate_pid(pid).await;
        }
    }
}
