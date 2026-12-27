//! `~/.multibot/sessions/<pid>.sock`, private to the user through its file mode.

use super::{Listener, SocketGuard};
use anyhow::{Result, ensure};
use std::{
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::net::{UnixListener, UnixStream};

pub(crate) fn root(home: &Path) -> PathBuf {
    home.join(".multibot/sessions")
}

pub(crate) fn own_path(home: &Path) -> PathBuf {
    root(home).join(format!("{}.sock", std::process::id()))
}

pub(crate) fn paths(home: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(root(home))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "sock"))
        .collect();
    paths.sort();
    paths
}

pub(crate) async fn connect(path: &Path) -> std::io::Result<UnixStream> {
    if let Some(pid) = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.parse::<libc::pid_t>().ok())
        .filter(|pid| *pid > 0)
        && unsafe { libc::kill(pid, 0) } == -1
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    {
        let _ = std::fs::remove_file(path);
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    let result = UnixStream::connect(path).await;
    if let Err(error) = &result
        && matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
        )
    {
        let _ = std::fs::remove_file(path);
    }
    result
}

pub(crate) async fn bind(home: &Path) -> Result<(UnixListener, SocketGuard)> {
    for directory in [home.join(".multibot"), root(home)] {
        match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                ensure!(
                    std::fs::symlink_metadata(&directory)?.is_dir(),
                    "Session socket directory is redirected"
                );
            }
            Err(e) => return Err(e.into()),
        }
    }
    std::fs::set_permissions(root(home), std::fs::Permissions::from_mode(0o700))?;
    for path in paths(home) {
        let _ = tokio::time::timeout(Duration::from_millis(100), connect(&path)).await;
    }
    let path = own_path(home);
    let listener = UnixListener::bind(&path)?;
    let guard = SocketGuard(path);
    std::fs::set_permissions(&guard.0, std::fs::Permissions::from_mode(0o600))?;
    Ok((listener, guard))
}

impl Listener for UnixListener {
    type Stream = UnixStream;

    async fn accept(&self) -> std::io::Result<UnixStream> {
        UnixListener::accept(self).await.map(|(stream, _)| stream)
    }

    fn token(&self) -> Option<Arc<str>> {
        None
    }
}
