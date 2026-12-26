//! The background process on the laptop: its lock, its settings watch and its `ssh` children.

use super::{Host, configured_hosts, retry_delay, serve_link, try_lock};
use crate::host_helper::HostHelper;
use crate::process::platform::apply_no_window;
use anyhow::{Context, Result};
use multibot_proto::normalize_machine_name;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

const DETACHED_PROCESS: u32 = 0x0000_0008;
const POLL: Duration = Duration::from_secs(10);
/// Commands this laptop runs at once, across all servers.
const MAX_CALLS: usize = 8;

/// Runs until the process is killed, or until an update replaced this executable. Returns at once
/// when another bridge is already running.
pub(crate) fn run() -> Result<()> {
    let data_dir = data_dir()?;
    std::fs::create_dir_all(&data_dir)?;
    let settings = data_dir.join("settings.json");
    // Asked once, because an update renames the running executable.
    let exe = std::env::current_exe()?;
    let bridge = Arc::new(Bridge {
        machine: normalize_machine_name(&std::env::var("COMPUTERNAME")?),
        helper: HostHelper::new_enabled(),
        calls: Arc::new(Semaphore::new(MAX_CALLS)),
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    loop {
        let Some(lock) = try_lock(&data_dir.join("host-bridge.lock"))? else {
            return Ok(());
        };
        runtime.block_on(serve_until_replaced(&bridge, &settings, &exe));
        drop(lock);
        let successor = std::process::Command::new(&exe)
            .arg("--host-bridge")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS)
            .spawn();
        // If the new version does not start, this one keeps serving until the next change.
        if successor.is_ok() {
            return Ok(());
        }
    }
}

struct Bridge {
    machine: String,
    helper: HostHelper,
    calls: Arc<Semaphore>,
}

/// Follows the desktop's settings, so an added server or a changed address needs no restart.
async fn serve_until_replaced(bridge: &Arc<Bridge>, settings: &Path, exe: &Path) {
    let running_exe = stamp(exe);
    let mut read = None;
    let mut links: HashMap<Host, JoinHandle<()>> = HashMap::new();
    loop {
        let current = stamp(settings);
        // The desktop may be writing the file right now. The next poll reads it again.
        if current.is_some()
            && current != read
            && let Ok(text) = std::fs::read_to_string(settings)
            && let Ok(hosts) = configured_hosts(&text)
        {
            read = current;
            links.retain(|host, link| {
                let keep = hosts.contains(host);
                if !keep {
                    link.abort();
                }
                keep
            });
            for host in hosts {
                links.entry(host).or_insert_with_key(|host| {
                    tokio::spawn(keep_connected(Arc::clone(bridge), host.clone()))
                });
            }
        }
        tokio::time::sleep(POLL).await;
        // The file is missing for a moment while an update swaps it.
        let replaced = stamp(exe).is_some_and(|current| Some(current) != running_exe);
        if replaced && bridge.calls.available_permits() == MAX_CALLS {
            break;
        }
    }
    for link in links.into_values() {
        link.abort();
        let _ = link.await;
    }
}

async fn keep_connected(bridge: Arc<Bridge>, host: Host) {
    let mut delay = None;
    loop {
        let started = Instant::now();
        // Nobody reads this process's output. An offline laptop fails here all day.
        let _ = connect(&bridge, &host).await;
        let wait = retry_delay(delay, started.elapsed());
        delay = Some(wait);
        tokio::time::sleep(wait).await;
    }
}

async fn connect(bridge: &Bridge, host: &Host) -> Result<()> {
    let mut command = tokio::process::Command::new(ssh_program());
    command
        .args(host.ssh_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    apply_no_window(&mut command);
    let mut ssh = command.spawn()?;
    let output = ssh.stdin.take().context("ssh has no stdin")?;
    let input = ssh.stdout.take().context("ssh has no stdout")?;
    serve_link(input, output, &bridge.machine, &bridge.helper, &bridge.calls).await
}

/// Modification time and size, or `None` while the file cannot be read.
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// The folder `multibot_core::MultibotSettings::data_dir` uses.
fn data_dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("MULTIBOT_DATA_DIR").map(PathBuf::from)
        && path.is_absolute()
    {
        return Ok(path);
    }
    let roaming = dirs::config_dir().context("The roaming profile folder is unavailable")?;
    Ok(roaming.join("Multibot"))
}

/// Explorer can start programs with a `PATH` that lost OpenSSH.
fn ssh_program() -> OsString {
    let on_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("ssh.exe").is_file()));
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let candidates = [
        PathBuf::from(system_root).join(r"System32\OpenSSH\ssh.exe"),
        PathBuf::from(r"C:\Program Files\Git\usr\bin\ssh.exe"),
    ];
    if !on_path && let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
        return path.into_os_string();
    }
    "ssh".into()
}
