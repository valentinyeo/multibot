//! How one Multibot process on this computer reaches another: a Unix socket, or on Windows a
//! loopback port with a token.
//!
//! Every daemon publishes one endpoint file. `paths` finds them, `connect` opens one and removes
//! it when its daemon is gone, and `bind` publishes this process's own.

use std::{path::PathBuf, sync::Arc};
use tokio::io::{AsyncRead, AsyncWrite};

#[cfg(any(windows, test))]
pub(crate) mod tcp;
#[cfg(unix)]
pub(crate) mod unix;

#[cfg(windows)]
pub(crate) use tcp::{bind, connect, own_path, paths};
#[cfg(unix)]
pub(crate) use unix::{bind, connect, own_path, paths};

pub(crate) trait Listener: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn accept(&self) -> impl Future<Output = std::io::Result<Self::Stream>> + Send;

    /// What a caller has to send as its first line, where the endpoint itself is not private.
    fn token(&self) -> Option<Arc<str>>;
}

/// Compares what a caller showed with `token` in constant time.
pub(crate) fn same_token(shown: &[u8], token: &str) -> bool {
    let difference = shown
        .iter()
        .zip(token.as_bytes())
        .fold(0u8, |sum, (a, b)| sum | (a ^ b));
    shown.len() == token.len() && difference == 0
}

/// Removes an endpoint file of this process when its daemon ends.
pub(crate) struct SocketGuard(pub(crate) PathBuf);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
