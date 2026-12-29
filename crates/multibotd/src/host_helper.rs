//! Opt-in host diagnostics, the daemon's replacement for the separate Local Helper agent.
//!
//! A daemon refuses every request unless it was started with `--enable-host-helper` or
//! `MULTIBOT_ENABLE_HOST_HELPER=1`. Everything here is cold, so a daemon that never enables the
//! helper does not page its code in.

#[cfg(any(windows, test))]
mod processes;
mod registry_guard;
pub(crate) mod runner;
#[cfg(windows)]
mod windows;

use crate::providers::system_time_ms;
use multibot_proto::{HostHelperCommand, ServerEvent, build_version};
use registry_guard::validate_shell_safety;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub(crate) const ENABLE_FLAG: &str = "--enable-host-helper";
const ENABLE_ENV: &str = "MULTIBOT_ENABLE_HOST_HELPER";
const DISABLED: &str = "host helper is disabled on this daemon";

const DEFAULT_SHELL_TIMEOUT_SECS: u64 = 30;
const MAX_SHELL_TIMEOUT_SECS: u64 = 120;
const MAX_SHELL_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_READ_BYTES: u64 = 512 * 1024;
const MAX_LS_ENTRIES: usize = 1_000;

/// Whether this process was started with the host helper enabled.
#[cold]
#[inline(never)]
pub(crate) fn is_enabled() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    enabled_from(&args, std::env::var(ENABLE_ENV).ok().as_deref())
}

fn enabled_from(args: &[String], env: Option<&str>) -> bool {
    // After a subcommand the flag is only text, such as a message for `sessions send`, and that
    // command may start the shared hub.
    let runs_daemon = args.first().is_some_and(|arg| arg.starts_with('-'));
    env == Some("1") || (runs_daemon && args.iter().any(|arg| arg == ENABLE_FLAG))
}

pub(crate) struct HostHelper {
    enabled: bool,
    started: Instant,
}

impl HostHelper {
    #[cold]
    #[inline(never)]
    pub(crate) fn new() -> Self {
        Self {
            enabled: is_enabled(),
            started: Instant::now(),
        }
    }

    /// For the laptop's background bridge, which exists only to run these commands.
    #[cfg(any(windows, test))]
    pub(crate) fn new_enabled() -> Self {
        Self {
            enabled: true,
            started: Instant::now(),
        }
    }

    /// Answers `id` from a thread of its own, because a shell command may run for two minutes and
    /// the shared disk lane serves session lists and search.
    #[cold]
    #[inline(never)]
    pub(crate) fn dispatch(
        &self,
        id: String,
        command: HostHelperCommand,
        hostname: &str,
        replies: UnboundedSender<ServerEvent>,
    ) {
        if !self.enabled {
            reply(&replies, id, Err(DISABLED.to_string().into()));
            return;
        }
        let uptime = self.started.elapsed();
        let hostname = hostname.to_string();
        let thread_id = id.clone();
        let thread_replies = replies.clone();
        let spawned = std::thread::Builder::new()
            .name("host-helper".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let outcome = run(command, &hostname, uptime);
                reply(&thread_replies, thread_id, outcome);
            });
        if let Err(error) = spawned {
            reply(
                &replies,
                id,
                Err(format!("Cannot start the host helper: {error}").into()),
            );
        }
    }
}

#[derive(Debug)]
struct Failure {
    message: String,
    /// What the command produced before it failed.
    data: Option<Value>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            data: None,
        }
    }
}

fn reply(replies: &UnboundedSender<ServerEvent>, id: String, outcome: Result<Value, Failure>) {
    let (ok, data, error) = match outcome {
        Ok(data) => (true, Some(data), None),
        Err(failure) => (false, failure.data, Some(failure.message)),
    };
    let _ = replies.send(ServerEvent::HostHelperResult {
        id,
        ok,
        data,
        error,
    });
}

#[cold]
#[inline(never)]
fn run(command: HostHelperCommand, hostname: &str, uptime: Duration) -> Result<Value, Failure> {
    match command {
        HostHelperCommand::Status => Ok(status(hostname, uptime)),
        HostHelperCommand::Shell {
            command,
            timeout_secs,
        } => shell(&command, timeout_secs),
        HostHelperCommand::Read { path, tail, grep } => {
            Ok(read(Path::new(&path), tail, grep.as_deref())?)
        }
        HostHelperCommand::Ls { path } => Ok(ls(Path::new(&path))?),
        #[cfg(windows)]
        HostHelperCommand::Ps { sort, limit, name } => {
            Ok(windows::ps(sort.as_deref(), limit, name.as_deref())?)
        }
        #[cfg(windows)]
        HostHelperCommand::Clip { set } => Ok(windows::clip(set.as_deref())?),
        #[cfg(windows)]
        HostHelperCommand::Screenshot => Ok(windows::screenshot()?),
        #[cfg(windows)]
        HostHelperCommand::Notify { message, title } => {
            Ok(windows::notify(&message, title.as_deref())?)
        }
        HostHelperCommand::SessionsList | HostHelperCommand::SessionsSend { .. } => {
            Err(String::from("Only a connected laptop answers session commands").into())
        }
        #[cfg(not(windows))]
        HostHelperCommand::Ps { .. }
        | HostHelperCommand::Clip { .. }
        | HostHelperCommand::Screenshot
        | HostHelperCommand::Notify { .. } => Err(format!(
            "This host helper command only works on Windows, and this daemon runs on {}",
            std::env::consts::OS
        )
        .into()),
    }
}

fn status(hostname: &str, uptime: Duration) -> Value {
    json!({
        "hostname": hostname,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "daemon_version": build_version(),
        "pid": std::process::id(),
        "uptime_secs": uptime.as_secs(),
    })
}

#[cold]
#[inline(never)]
fn shell(command: &str, timeout_secs: Option<u64>) -> Result<Value, Failure> {
    validate_shell_safety(command)?;
    let timeout_secs = timeout_secs
        .unwrap_or(DEFAULT_SHELL_TIMEOUT_SECS)
        .clamp(1, MAX_SHELL_TIMEOUT_SECS);
    let output = runner::run(
        shell_process(command)?,
        None,
        Duration::from_secs(timeout_secs),
        MAX_SHELL_OUTPUT_BYTES,
    )?;
    let data = json!({
        "exit_code": output.exit_code,
        "stdout": output.stdout.text(),
        "stderr": output.stderr.text(),
        "truncated": output.stdout.truncated || output.stderr.truncated,
    });
    if output.timed_out {
        return Err(Failure {
            message: format!("The command was stopped after {timeout_secs} seconds"),
            data: Some(data),
        });
    }
    Ok(data)
}

#[cfg(windows)]
fn shell_process(command: &str) -> Result<Command, String> {
    windows::powershell(command)
}

#[cfg(not(windows))]
fn shell_process(command: &str) -> Result<Command, String> {
    let mut process = Command::new("sh");
    process.arg("-c").arg(command);
    Ok(process)
}

/// Reads at most `MAX_READ_BYTES`: the end of the file when `tail` is set, else the start.
#[cold]
#[inline(never)]
fn read(path: &Path, tail: Option<usize>, grep: Option<&str>) -> Result<Value, String> {
    let fail = |error: std::io::Error| format!("Cannot read {}: {error}", path.display());
    let metadata = std::fs::metadata(path).map_err(fail)?;
    // Opening a pipe or a device can block forever.
    if !metadata.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    let size = metadata.len();
    let truncated = size > MAX_READ_BYTES;
    let mut file = std::fs::File::open(path).map_err(fail)?;
    let skipped_start = truncated && tail.is_some();
    if skipped_start {
        file.seek(SeekFrom::Start(size - MAX_READ_BYTES))
            .map_err(fail)?;
    }
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES)
        .read_to_end(&mut bytes)
        .map_err(fail)?;
    let decoded = String::from_utf8_lossy(&bytes);
    let mut text: &str = &decoded;
    if skipped_start && let Some((_partial_line, rest)) = text.split_once('\n') {
        text = rest;
    }
    let content = if tail.is_none() && grep.is_none() {
        text.to_string()
    } else {
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| grep.is_none_or(|needle| line.contains(needle)))
            .collect();
        let first = tail.map_or(0, |tail| lines.len().saturating_sub(tail));
        lines[first..].join("\n")
    };
    Ok(json!({
        "content": content,
        "size_bytes": size,
        "truncated": truncated,
    }))
}

#[cold]
#[inline(never)]
fn ls(path: &Path) -> Result<Value, String> {
    let fail = |error: std::io::Error| format!("Cannot list {}: {error}", path.display());
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in std::fs::read_dir(path).map_err(fail)? {
        if entries.len() == MAX_LS_ENTRIES {
            truncated = true;
            break;
        }
        entries.push(entry.map_err(fail)?);
    }
    entries.sort_by_key(std::fs::DirEntry::file_name);
    let entries: Vec<Value> = entries
        .iter()
        .map(|entry| {
            // Follows links, and falls back to the link itself when its target is gone.
            let metadata = std::fs::metadata(entry.path())
                .or_else(|_| entry.metadata())
                .ok();
            json!({
                "name": entry.file_name().to_string_lossy(),
                "is_dir": metadata.as_ref().is_some_and(std::fs::Metadata::is_dir),
                "size_bytes": metadata.as_ref().map(std::fs::Metadata::len),
                "modified_ms": metadata
                    .and_then(|metadata| metadata.modified().ok())
                    .map(system_time_ms),
            })
        })
        .collect();
    Ok(json!({ "entries": entries, "truncated": truncated }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "multibotd-host-helper-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn is_disabled_unless_the_flag_or_the_variable_enables_it() {
        assert!(!enabled_from(&args(&[]), None));
        assert!(!enabled_from(&args(&["--stdio"]), None));
        assert!(!enabled_from(&args(&["--stdio"]), Some("0")));
        assert!(!enabled_from(&args(&["--stdio"]), Some("")));
        assert!(enabled_from(&args(&["--stdio"]), Some("1")));
        assert!(enabled_from(&args(&["--stdio", ENABLE_FLAG]), None));
        assert!(enabled_from(&args(&[ENABLE_FLAG]), None));
        let message = args(&["sessions", "send", "chat", ENABLE_FLAG]);
        assert!(!enabled_from(&message, None));
    }

    #[test]
    fn a_disabled_helper_refuses_without_running_the_command() {
        let helper = HostHelper {
            enabled: false,
            started: Instant::now(),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        helper.dispatch("h1".into(), HostHelperCommand::Status, "host", tx);
        assert_eq!(
            rx.try_recv().unwrap(),
            ServerEvent::HostHelperResult {
                id: "h1".into(),
                ok: false,
                data: None,
                error: Some("host helper is disabled on this daemon".into()),
            }
        );
    }

    #[test]
    fn status_describes_the_daemon() {
        let status = run(
            HostHelperCommand::Status,
            "laptop",
            Duration::from_millis(7_900),
        )
        .unwrap();
        assert_eq!(
            status,
            json!({
                "hostname": "laptop",
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "daemon_version": build_version(),
                "pid": std::process::id(),
                "uptime_secs": 7,
            })
        );
    }

    #[test]
    fn read_filters_before_it_takes_the_tail() {
        let dir = temp_dir("read");
        let path = dir.join("app.log");
        std::fs::write(&path, "error 1\ninfo\nerror 2\nerror 3\ninfo\n").unwrap();
        let content = |tail, grep| read(&path, tail, grep).unwrap()["content"].clone();
        assert_eq!(
            content(None, None),
            "error 1\ninfo\nerror 2\nerror 3\ninfo\n"
        );
        assert_eq!(content(Some(2), None), "error 3\ninfo");
        assert_eq!(content(None, Some("error")), "error 1\nerror 2\nerror 3");
        assert_eq!(content(Some(2), Some("error")), "error 2\nerror 3");
        assert_eq!(content(Some(50), Some("missing")), "");

        assert!(read(&dir, None, None).unwrap_err().contains("not a file"));
        assert!(read(&dir.join("missing"), None, None).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_stops_at_the_size_cap_from_either_end() {
        let dir = temp_dir("read-cap");
        let path = dir.join("big.log");
        let lines: String = (0..100_000).map(|n| format!("line {n:06}\n")).collect();
        std::fs::write(&path, &lines).unwrap();

        let head = read(&path, None, None).unwrap();
        assert_eq!(head["truncated"], true);
        assert_eq!(head["size_bytes"], lines.len());
        assert_eq!(head["content"], lines[..512 * 1024]);

        let tail = read(&path, Some(usize::MAX), None).unwrap();
        let content = tail["content"].as_str().unwrap();
        assert!(content.len() <= 512 * 1024);
        assert!(content.ends_with("line 099999"));
        assert!(content.lines().all(|line| line.len() == "line 000000".len()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ls_lists_sorted_entries_with_sizes() {
        let dir = temp_dir("ls");
        std::fs::write(dir.join("b.txt"), "hello").unwrap();
        std::fs::create_dir(dir.join("a")).unwrap();
        let listing = ls(&dir).unwrap();
        assert_eq!(listing["truncated"], false);
        let entries = listing["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["name"], "a");
        assert_eq!(entries[0]["is_dir"], true);
        assert_eq!(entries[1]["name"], "b.txt");
        assert_eq!(entries[1]["is_dir"], false);
        assert_eq!(entries[1]["size_bytes"], 5);
        assert!(entries[1]["modified_ms"].as_i64().unwrap() > 0);
        assert!(ls(&dir.join("missing")).is_err());

        for n in 0..=MAX_LS_ENTRIES {
            std::fs::write(dir.join(format!("a/{n}")), "").unwrap();
        }
        let listing = ls(&dir.join("a")).unwrap();
        assert_eq!(listing["truncated"], true);
        assert_eq!(listing["entries"].as_array().unwrap().len(), MAX_LS_ENTRIES);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shell_refuses_a_registry_wipe_before_it_runs() {
        let failure = shell(r"New-Item HKCU:\Software\Messages -Force", None).unwrap_err();
        assert!(failure.message.contains("IGSH-694"), "{}", failure.message);
        assert!(failure.data.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn shell_reports_the_exit_code_and_both_streams() {
        let data = shell("echo out; echo err >&2; exit 3", None).unwrap();
        assert_eq!(
            data,
            json!({"exit_code": 3, "stdout": "out\n", "stderr": "err\n", "truncated": false})
        );
    }

    #[cfg(unix)]
    #[test]
    fn shell_output_is_capped_without_blocking_the_command() {
        let data = shell("head -c 1000000 /dev/zero | tr '\\0' x", None).unwrap();
        assert_eq!(data["exit_code"], 0);
        assert_eq!(data["truncated"], true);
        assert_eq!(data["stdout"].as_str().unwrap().len(), 256 * 1024);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shell_timeout_kills_the_whole_tree_and_keeps_partial_output() {
        let started = Instant::now();
        let failure = shell("sleep 60 & echo $!; sleep 60", Some(1)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(failure.message.contains("after 1 seconds"));
        let data = failure.data.unwrap();
        assert_eq!(data["exit_code"], Value::Null);
        let background: u32 = data["stdout"].as_str().unwrap().trim().parse().unwrap();
        // Init reaps the orphan a moment after the signal; a zombie counts as gone.
        let running = || {
            std::fs::read_to_string(format!("/proc/{background}/stat"))
                .is_ok_and(|stat| !stat.contains(") Z "))
        };
        while running() {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn desktop_commands_need_windows() {
        for command in [
            HostHelperCommand::Ps {
                sort: None,
                limit: None,
                name: None,
            },
            HostHelperCommand::Clip { set: None },
            HostHelperCommand::Screenshot,
            HostHelperCommand::Notify {
                message: "hi".into(),
                title: None,
            },
        ] {
            let failure = run(command, "host", Duration::ZERO).unwrap_err();
            assert!(failure.message.contains("only works on Windows"));
        }
    }
}
