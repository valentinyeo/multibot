//! A loopback port with a token (see `tcp`), and a hub that starts without a window.
//!
//! Windows cannot hand a file lock to a child, so the hub takes `~/.multibot/hub.lock` itself and
//! a client only looks whether it is free.

use super::tcp;
use crate::{
    compute_binary_hash, host_bridge_client::try_lock, peers::create_private_dir,
    sessions::{SocketGuard, transport::tcp::TokenListener},
};
use anyhow::{Context, Result, ensure};
use multibot_proto::{BridgeMachineInfo, ClientRequest};
use serde_json::Value;
use std::{
    fs::File,
    net::TcpStream,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
/// A client that looks at the lock holds it for a moment.
const LOCK_WAIT: Duration = Duration::from_millis(500);
const PROJECTS_DIR: &str = "MULTIBOT_PROJECTS_DIR";

pub(crate) type Stream = TcpStream;

pub(super) fn root() -> Result<PathBuf> {
    let root = dirs::home_dir()
        .context("The user profile folder is unavailable")?
        .join(".multibot");
    // Two clients may create it at the same time.
    if let Err(error) = create_private_dir(&root)
        && !root.is_dir()
    {
        return Err(error);
    }
    Ok(root)
}

/// Takes the hub's lifetime lock. `None` means another hub runs.
pub(super) fn claim(root: &Path) -> Result<Option<File>> {
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        let lock = try_lock(&root.join(tcp::LOCK))?;
        if lock.is_some() || Instant::now() >= deadline {
            return Ok(lock);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Keeps this process's pipes out of its children. Windows passes every inheritable handle on, and
/// a hub that held the client's stdout would keep the desktop waiting for its end.
fn keep_pipes_private() {
    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STD_INPUT_HANDLE: i32 = -10;
    const STD_OUTPUT_HANDLE: i32 = -11;
    const STD_ERROR_HANDLE: i32 = -12;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(id: i32) -> *mut std::ffi::c_void;
        fn SetHandleInformation(object: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }

    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: both calls take any value and report a missing handle as an error.
        unsafe { SetHandleInformation(GetStdHandle(id), HANDLE_FLAG_INHERIT, 0) };
    }
}

fn spawn(root: &Path) -> Result<Child> {
    keep_pipes_private();
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--hub")
        // The folder of a running process cannot be deleted, and the hub outlives its client.
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if crate::host_helper::is_enabled() {
        command.arg(crate::host_helper::ENABLE_FLAG);
    }
    detach(&mut command);
    Ok(command.spawn()?)
}

/// One client's way to the hub.
pub(super) struct Connector {
    root: PathBuf,
    hash: String,
    /// The projects folder of a desktop, empty if it has none. A bridged stream starts the daemon
    /// without `--stdio` and does not know the setting.
    projects_dir: Option<String>,
    hub: Option<Child>,
}

impl Connector {
    pub(super) fn new() -> Result<Self> {
        let from_desktop = std::env::args().any(|arg| arg == "--stdio");
        Ok(Self {
            root: root()?,
            hash: compute_binary_hash(),
            projects_dir: from_desktop.then(|| std::env::var(PROJECTS_DIR).unwrap_or_default()),
            hub: None,
        })
    }

    /// Connects to the running hub. `None` means it is making way for this binary.
    pub(super) fn dial(&self, deadline: Instant) -> Result<Option<Stream>> {
        tcp::dial(
            &self.root,
            &self.hash,
            self.projects_dir.as_deref(),
            deadline,
        )
    }

    /// Starts a hub, unless one holds the lock or the one started here is still coming up.
    pub(super) fn start_hub(&mut self) -> Result<()> {
        if let Some(hub) = &mut self.hub {
            match hub.try_wait()? {
                None => return Ok(()),
                // It succeeds when another hub was faster.
                Some(status) => ensure!(status.success(), "The hub did not start ({status})"),
            }
        }
        if tcp::clear_abandoned(&self.root)? {
            self.hub = Some(spawn(&self.root)?);
        }
        Ok(())
    }
}

pub(super) async fn bind(root: &Path, hash: &str) -> Result<(TokenListener, SocketGuard)> {
    tcp::bind(root, hash).await
}

/// Uses the projects folder of the desktop that connects. The desktop restarts its client to
/// change the folder, which no longer restarts the daemon.
pub(super) fn adopt_projects_dir(handshake: &Value) {
    let Some(dir) = handshake["projects_dir"].as_str() else {
        return;
    };
    // SAFETY: Windows guards the environment with a lock of its own.
    unsafe {
        if dir.is_empty() || dir.contains('\0') {
            std::env::remove_var(PROJECTS_DIR);
        } else {
            std::env::set_var(PROJECTS_DIR, dir);
        }
    }
}

/// Laptops register with the hub of a server, so the hub of a laptop never has any.
#[derive(Clone)]
pub(super) struct HostBridge;

impl HostBridge {
    pub(super) fn handle(
        &self,
        _client: u64,
        _wire: &mpsc::Sender<String>,
        _request: ClientRequest,
    ) -> Option<Vec<BridgeMachineInfo>> {
        None
    }

    pub(super) fn machine_infos(&self) -> Vec<BridgeMachineInfo> {
        Vec::new()
    }

    pub(super) fn take_reply(&self, _client: u64, line: String) -> Option<String> {
        Some(line)
    }

    pub(super) fn disconnect(&self, _client: u64) -> Option<Vec<BridgeMachineInfo>> {
        None
    }

    pub(super) fn clear(&self) {}
}

pub(super) fn host_bridge(_root: &Path) -> (HostBridge, Option<SocketGuard>) {
    (HostBridge, None)
}

/// The installed binary, unless it is the one already running. An update renames the running
/// executable and puts the new one in its place.
pub(super) fn successor_binary(_root: &Path, running_hash: &str) -> Option<PathBuf> {
    let installed = compute_binary_hash();
    if installed.is_empty() || installed == running_hash {
        return None;
    }
    std::env::current_exe().ok()
}

pub(super) fn detach(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
}
