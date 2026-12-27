//! `~/.multibot/hub.sock`, private to the user through its file mode.

pub(super) use crate::host_bridge::HostBridge;
use crate::{compute_binary_hash, host_bridge, sessions::SocketGuard};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    fs::{File, OpenOptions},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};
use tokio::net::UnixListener;

pub(crate) type Stream = UnixStream;

#[cold]
#[inline(never)]
pub(super) fn root() -> Result<PathBuf> {
    let root = dirs::home_dir()
        .context("HOME is unavailable")?
        .join(".multibot");
    match std::fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                std::fs::symlink_metadata(&root)?.is_dir(),
                "Hub directory is redirected"
            );
        }
        Err(e) => return Err(e.into()),
    }
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    Ok(root)
}

#[cold]
#[inline(never)]
fn lock_file(root: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("hub.lock"))?)
}

#[cold]
#[inline(never)]
fn try_lock(file: &File) -> bool {
    // flock follows the open file description, so the child can inherit this exact lock.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Takes the hub's lifetime lock, or the one its launcher already holds. `None` means another hub
/// runs.
#[cold]
#[inline(never)]
pub(super) fn claim(root: &Path) -> Result<Option<File>> {
    let args: Vec<_> = std::env::args().collect();
    let lock = if let Some(index) = args.iter().position(|a| a == "--hub-lock-fd") {
        let fd: i32 = args
            .get(index + 1)
            .context("Missing hub lock fd")?
            .parse()?;
        ensure!(fd > 2, "Invalid hub lock fd");
        let file = unsafe { File::from_raw_fd(fd) };
        // Agent children must never inherit the hub's lifetime lock.
        ensure!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
            "Cannot protect hub lock"
        );
        file
    } else {
        lock_file(root)?
    };
    Ok(try_lock(&lock).then_some(lock))
}

#[cold]
#[inline(never)]
fn spawn(root: &Path, lock: File) -> Result<()> {
    let fd = lock.as_raw_fd();
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--hub")
        .arg("--hub-lock-fd")
        .arg(fd.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if crate::host_helper::is_enabled() {
        command.arg(crate::host_helper::ENABLE_FLAG);
    }
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Only the lock holder may remove an abandoned socket.
    match std::fs::remove_file(root.join("hub.sock")) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut child = command.spawn()?;
    // Reap an early failure without tying the hub lifetime to this SSH bridge.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// One client's way to the hub.
pub(super) struct Connector {
    root: PathBuf,
    socket: PathBuf,
    hash: String,
}

impl Connector {
    #[cold]
    #[inline(never)]
    pub(super) fn new() -> Result<Self> {
        let root = root()?;
        let socket = root.join("hub.sock");
        ensure!(socket.as_os_str().len() < 104, "Hub socket path is too long");
        Ok(Self {
            root,
            socket,
            hash: compute_binary_hash(),
        })
    }

    /// Connects to the running hub. `None` means it is making way for this binary.
    #[cold]
    #[inline(never)]
    pub(super) fn dial(&self, deadline: Instant) -> Result<Option<Stream>> {
        let stream = UnixStream::connect(&self.socket)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "Hub startup deadline elapsed");
        stream.set_read_timeout(Some(remaining))?;
        stream.set_write_timeout(Some(remaining))?;
        let hello = json!({"__hub_op":"handshake","binary_hash":self.hash});
        if !super::greet(&stream, &hello, &self.hash)? {
            return Ok(None);
        }
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        Ok(Some(stream))
    }

    /// Starts a hub, unless one holds the lock.
    #[cold]
    #[inline(never)]
    pub(super) fn start_hub(&mut self) -> Result<()> {
        let lock = lock_file(&self.root)?;
        if try_lock(&lock) {
            spawn(&self.root, lock)?;
        }
        Ok(())
    }
}

/// Binds an owner-only socket at `path`, replacing one a crashed hub left behind.
#[cold]
#[inline(never)]
fn bind_socket(path: PathBuf) -> Result<(UnixListener, SocketGuard)> {
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(&path)?;
    let socket = SocketGuard(path);
    std::fs::set_permissions(&socket.0, std::fs::Permissions::from_mode(0o600))?;
    Ok((listener, socket))
}

pub(super) async fn bind(root: &Path, _hash: &str) -> Result<(UnixListener, SocketGuard)> {
    bind_socket(root.join("hub.sock"))
}

/// The laptops registered with this hub, and the socket that agents reach them through.
#[cold]
#[inline(never)]
pub(super) fn host_bridge(root: &Path) -> (HostBridge, Option<SocketGuard>) {
    let host_bridge = HostBridge::default();
    let socket = match bind_socket(root.join(host_bridge::SOCKET_NAME)) {
        Ok((listener, guard)) => {
            host_bridge.serve(listener);
            Some(guard)
        }
        Err(error) => {
            eprintln!("Host helper socket unavailable: {error:#}");
            None
        }
    };
    (host_bridge, socket)
}

/// The installed binary, unless it is the one already running. Relaunching that one could loop,
/// because a client with a third binary would retire it again.
#[cold]
#[inline(never)]
pub(super) fn successor_binary(root: &Path, _running_hash: &str) -> Option<PathBuf> {
    let installed = std::fs::canonicalize(root.join("multibotd")).ok()?;
    // A binary deleted by the upgrade no longer resolves, which also means it was replaced.
    let running = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    (running.as_ref() != Some(&installed)).then_some(installed)
}

pub(super) fn detach(command: &mut Command) {
    command.process_group(0);
}
