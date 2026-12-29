//! Runs one child process with a deadline and bounded output.

use crate::process::platform::apply_no_window_std;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const MAX_STDERR_BYTES: usize = 256 * 1024;
const EXIT_POLL: Duration = Duration::from_millis(15);
/// How long output may lag behind the exit. A process the command left running can hold the pipe
/// open forever, so reading to the end is never guaranteed.
const DRAIN_WAIT: Duration = Duration::from_secs(1);

pub(super) struct RunOutput {
    /// `None` when a signal ended the process.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: Captured,
    pub stderr: Captured,
}

#[derive(Default)]
pub(super) struct Captured {
    bytes: Vec<u8>,
    pub truncated: bool,
}

impl Captured {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

struct Capture {
    captured: Arc<Mutex<Captured>>,
    finished: Receiver<()>,
}

impl Capture {
    /// Keeps the first `limit` bytes and discards the rest, so the child never blocks on a full
    /// pipe.
    fn start(mut reader: impl Read + Send + 'static, limit: usize) -> std::io::Result<Self> {
        let captured = Arc::new(Mutex::new(Captured::default()));
        let (finish, finished) = channel::<()>();
        let shared = Arc::clone(&captured);
        thread("host-helper-out").spawn(move || {
            // Dropping the sender tells `take` that the pipe closed.
            let _finish = finish;
            let mut chunk = [0u8; 8 * 1024];
            loop {
                let read = match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut captured = shared.lock().unwrap_or_else(PoisonError::into_inner);
                let kept = read.min(limit - captured.bytes.len());
                captured.bytes.extend_from_slice(&chunk[..kept]);
                captured.truncated |= kept < read;
            }
        })?;
        Ok(Self { captured, finished })
    }

    fn take(self) -> Captured {
        let _ = self.finished.recv_timeout(DRAIN_WAIT);
        std::mem::take(&mut *self.captured.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn thread(name: &str) -> std::thread::Builder {
    std::thread::Builder::new()
        .name(name.into())
        .stack_size(128 * 1024)
}

/// Runs `command` to its exit. Past `timeout` it kills the command and everything it started.
#[cold]
#[inline(never)]
pub(super) fn run(
    mut command: Command,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<RunOutput, String> {
    apply_no_window_std(&mut command);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Cannot start the command: {error}"))?;
    let result = supervise(&mut child, stdin, timeout, max_stdout_bytes);
    if result.is_err() {
        kill_tree(&mut child);
    }
    result.map_err(|error| format!("Cannot supervise the command: {error}"))
}

fn supervise(
    child: &mut Child,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> std::io::Result<RunOutput> {
    let deadline = Instant::now() + timeout;
    let missing_pipe = || std::io::Error::other("output pipe is missing");
    let stdout = Capture::start(
        child.stdout.take().ok_or_else(missing_pipe)?,
        max_stdout_bytes,
    )?;
    let stderr = Capture::start(
        child.stderr.take().ok_or_else(missing_pipe)?,
        MAX_STDERR_BYTES,
    )?;
    if let (Some(payload), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // On its own thread, because a child that never reads would block the deadline.
        thread("host-helper-in").spawn(move || {
            let _ = pipe.write_all(&payload);
        })?;
    }
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (Some(status), false);
        }
        if Instant::now() >= deadline {
            kill_tree(child);
            break (None, true);
        }
        std::thread::sleep(EXIT_POLL);
    };
    Ok(RunOutput {
        exit_code: status.and_then(|status| status.code()),
        timed_out,
        stdout: stdout.take(),
        stderr: stderr.take(),
    })
}

/// Kills `child` and everything it started. On Unix the caller must have started it as the leader
/// of its own process group.
#[cold]
#[inline(never)]
pub(crate) fn kill_tree(child: &mut Child) {
    // SAFETY: plain signal call. The caller made the child the leader of its own process group, and
    // it is not reaped yet, so the group id cannot belong to anyone else.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    #[cfg(windows)]
    crate::process::platform::terminate_pid_sync(child.id());
    let _ = child.kill();
    let _ = child.wait();
}
