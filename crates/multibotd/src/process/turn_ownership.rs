//! One live agent process per chat, even across daemon restarts.
//!
//! The manager tracks children in memory, so a daemon that crashed forgets a child that keeps
//! running and writing to the chat. Each running child is therefore also recorded in
//! `~/.multibot/active-turns/<session_id>.json`, and every launch checks that record first.
//!
//! Pids get recycled, so a pid only counts as the recorded process when its start time matches
//! too. A process whose identity cannot be proven is never signalled.

use super::harness_rename::is_safe_session_id;
use super::*;
use crate::providers::{with_file_lock, write_json_atomic};
use std::fs;
use std::time::Instant;

const ACTIVE_TURNS_DIR: &str = ".multibot/active-turns";
const LIVE_OWNER: &str = "Another Multibot daemon is still finishing a turn for this chat; wait a moment and try again.";
/// How long an orphan gets to exit on its own before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long a killed orphan may take to disappear.
const KILL_GRACE: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Serialize, Deserialize)]
struct ActiveTurnRecord {
    pid: u32,
    owner_pid: u32,
    agent: AgentKind,
    session_id: String,
    /// `process_start` of `pid`: clock ticks since boot on Linux, the creation time on Windows.
    #[serde(rename = "linux_start_ticks")]
    start_ticks: Option<u64>,
    #[serde(default)]
    owner_start_ticks: Option<u64>,
    started_at_ms: i64,
}

impl ActiveTurnRecord {
    fn child_alive(&self) -> bool {
        self.start_ticks
            .is_some_and(|start| is_same_process(self.pid, start))
    }

    fn owner_alive(&self) -> bool {
        match self.owner_start_ticks {
            Some(start) => is_same_process(self.owner_pid, start),
            None => platform::is_pid_alive(self.owner_pid),
        }
    }

    fn owned_by_this_daemon(&self) -> bool {
        self.owner_pid == std::process::id() && self.owner_alive()
    }
}

/// Only plain ids become file names, so a session id can never escape the directory.
fn record_path(home: &Path, session_id: &str) -> Option<PathBuf> {
    is_safe_session_id(session_id)
        .then(|| home.join(ACTIVE_TURNS_DIR).join(format!("{session_id}.json")))
}

fn read_record(path: &Path, session_id: &str) -> Option<ActiveTurnRecord> {
    let record: ActiveTurnRecord = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (record.session_id == session_id).then_some(record)
}

/// Records `pid` as the process running `session_id`. A failed write only loses the protection
/// after a crash, so it never fails the launch.
pub(super) fn record_active_child(home: &Path, session_id: &str, agent: AgentKind, pid: u32) {
    let Some(path) = record_path(home, session_id).filter(|_| pid != 0) else {
        return;
    };
    let owner_pid = std::process::id();
    let record = ActiveTurnRecord {
        pid,
        owner_pid,
        agent,
        session_id: session_id.to_string(),
        start_ticks: process_start(pid),
        owner_start_ticks: process_start(owner_pid),
        started_at_ms: now_ms(),
    };
    if let Err(err) = with_file_lock(&path, || write_json_atomic(&path, &record)) {
        eprintln!("failed to record the running process for {session_id}: {err:#}");
    }
}

/// Removes the record of `pid`. A record that already names a newer process stays.
pub(super) fn clear_active_child(home: &Path, session_id: &str, pid: u32) {
    let Some(path) = record_path(home, session_id).filter(|path| path.is_file()) else {
        return;
    };
    let cleared = with_file_lock(&path, || {
        if read_record(&path, session_id).is_some_and(|record| record.pid == pid) {
            fs::remove_file(&path)?;
        }
        Ok(())
    });
    if let Err(err) = cleared {
        eprintln!("failed to clear the process record for {session_id}: {err:#}");
    }
}

/// Makes sure no process from another daemon still runs `session_id` before a new one starts.
///
/// An orphan of a dead daemon is stopped; a turn of a live daemon is left alone and refuses the
/// launch. This blocks while an orphan exits, so call it without holding the `state` lock.
pub(super) fn reclaim_or_guard_prior_owner(
    home: &Path,
    session_id: &str,
    agent: AgentKind,
) -> Result<()> {
    if let Some(record) =
        record_path(home, session_id).and_then(|path| read_record(&path, session_id))
        && !record.owned_by_this_daemon()
    {
        if let Some(start) = record.start_ticks.filter(|_| record.child_alive()) {
            anyhow::ensure!(!record.owner_alive(), LIVE_OWNER);
            stop_orphan(record.pid, start)?;
        }
        clear_active_child(home, session_id, record.pid);
    }
    #[cfg(target_os = "linux")]
    if agent == AgentKind::Claude {
        stop_unrecorded_claude_orphans(home, session_id)?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = agent;
    Ok(())
}

/// Stops Claude processes left behind by a daemon that did not write records yet.
#[cfg(target_os = "linux")]
fn stop_unrecorded_claude_orphans(home: &Path, session_id: &str) -> Result<()> {
    let native = MetadataStore::load(home)
        .get(session_id)
        .and_then(|entry| entry.native_session_id.clone())
        .filter(|native| native != session_id);
    for id in std::iter::once(session_id).chain(native.as_deref()) {
        for (pid, published_start) in external_claude::claude_session_pids(home, id) {
            let Some(stat) = read_proc_stat(pid) else {
                continue;
            };
            let recycled = published_start.is_some_and(|start| start != stat.start_ticks);
            let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            if !recycled && is_orphaned_claude(stat.ppid, &cmdline) {
                stop_orphan(pid, stat.start_ticks)?;
            }
        }
    }
    Ok(())
}

/// Whether this is a Claude CLI whose parent died. A CLI the user runs in a terminal still has
/// its shell or tmux as parent, so it never matches.
#[cfg(target_os = "linux")]
fn is_orphaned_claude(ppid: u32, cmdline: &[u8]) -> bool {
    ppid == 1 && external_claude::cmdline_runs_claude(cmdline)
}

/// Asks the process to exit, then kills it. Fails if it survives both, because starting a second
/// copy next to it is the bug this module prevents.
fn stop_orphan(pid: u32, start: u64) -> Result<()> {
    for (force, grace) in [(false, STOP_GRACE), (true, KILL_GRACE)] {
        if !is_same_process(pid, start) {
            return Ok(());
        }
        signal_stop(pid, force);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if !is_same_process(pid, start) {
                return Ok(());
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
    anyhow::ensure!(
        !is_same_process(pid, start),
        "An earlier process for this chat (pid {pid}) could not be stopped; try again."
    );
    Ok(())
}

#[cfg(unix)]
fn signal_stop(pid: u32, force: bool) {
    let Some(pid) = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 1) else {
        return;
    };
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: plain syscall on a positive pid, so it can only reach that one process.
    unsafe {
        libc::kill(pid, signal);
    }
}

/// `taskkill /F` is the only stop Windows offers here, so the first call already forces.
#[cfg(not(unix))]
fn signal_stop(pid: u32, _force: bool) {
    platform::terminate_pid_sync(pid);
}

fn is_same_process(pid: u32, start: u64) -> bool {
    process_start(pid) == Some(start)
}

/// When the live process `pid` started, which tells it apart from a later one with the same pid.
/// `None` when it is gone, a zombie, or this platform cannot tell.
#[cfg(target_os = "linux")]
pub(super) fn process_start(pid: u32) -> Option<u64> {
    read_proc_stat(pid).map(|stat| stat.start_ticks)
}

#[cfg(windows)]
pub(super) fn process_start(pid: u32) -> Option<u64> {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut std::ffi::c_void;
        fn GetProcessTimes(
            process: *mut std::ffi::c_void,
            creation: *mut u64,
            exit: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn CloseHandle(object: *mut std::ffi::c_void) -> i32;
    }

    if !platform::is_pid_alive(pid) {
        return None;
    }
    let (mut creation, mut exit, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: kernel32 FFI with a valid PID; a FILETIME is two little-endian u32 halves, so an
    // aligned u64 holds it; the non-null handle is closed.
    let ok = unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let ok = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        ok
    };
    (ok != 0).then_some(creation)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) fn process_start(_pid: u32) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
struct ProcStat {
    ppid: u32,
    start_ticks: u64,
}

#[cfg(target_os = "linux")]
fn read_proc_stat(pid: u32) -> Option<ProcStat> {
    // The program name can hold any bytes, so this is not always valid UTF-8.
    let raw = fs::read(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat(&String::from_utf8_lossy(&raw))
}

/// Parses `/proc/<pid>/stat`; a zombie or dead entry is `None`. The program name may itself
/// contain spaces and parentheses, so fields are counted from the last `)`.
#[cfg(target_os = "linux")]
fn parse_proc_stat(stat: &str) -> Option<ProcStat> {
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    if matches!(*fields.first()?, "Z" | "X") {
        return None;
    }
    Some(ProcStat {
        ppid: fields.get(1)?.parse().ok()?,
        start_ticks: fields.get(19)?.parse().ok()?,
    })
}

#[cfg(test)]
#[path = "turn_ownership_tests.rs"]
mod tests;
