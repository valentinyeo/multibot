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
    raw.split(|byte| *byte == 0)
        .filter_map(|arg| std::str::from_utf8(arg).ok())
        .any(|arg| arg.to_ascii_lowercase().contains("claude"))
}

#[cfg(all(unix, not(target_os = "linux")))]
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

impl ProcessManager {
    /// Sends `SIGTERM` to `pid`, waits up to a second, then escalates to `SIGKILL`.
    async fn terminate_pid(pid: u32) {
        let alive = |pid: u32| async move {
            Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await
                .is_ok_and(|status| status.success())
        };
        let _ = Command::new("kill")
            .args(["-s", "TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        for _ in 0..40 {
            if !alive(pid).await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = Command::new("kill")
            .args(["-s", "KILL", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }

    /// Stops every external `claude` process that owns `session_id`. Errors stay non-fatal.
    pub(super) async fn stop_external_claude_processes(&self, session_id: &str) {
        if !harness_rename::is_safe_session_id(session_id) {
            return;
        }
        let dir = self.home.join(".claude/sessions");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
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
            pids.push(pid);
        }
        for pid in pids {
            // A recycled pid must never be signalled, so prove the program first.
            if !pid_runs_claude(pid) {
                continue;
            }
            Self::terminate_pid(pid).await;
        }
    }
}
