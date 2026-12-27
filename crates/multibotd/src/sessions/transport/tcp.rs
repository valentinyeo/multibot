//! `127.0.0.1:<port>`, described by `~/.multibot/sessions-<pid>.tcp.json`.
//!
//! Every user of the computer can open a loopback port, so a caller has to prove with the token
//! that it can read this user's profile.

use super::{Listener, SocketGuard};
use crate::{
    peers::{create_private_dir, write_atomic},
    process::platform::is_pid_alive,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{Error, ErrorKind},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
};

const PREFIX: &str = "sessions-";
const SUFFIX: &str = ".tcp.json";

#[derive(Serialize, Deserialize)]
pub(crate) struct Endpoint {
    pub(crate) port: u16,
    pub(crate) token: String,
    pub(crate) pid: u32,
}

pub(crate) struct TokenListener {
    listener: TcpListener,
    token: Arc<str>,
}

impl TokenListener {
    /// Listens on a free loopback port, with a token of its own.
    pub(crate) async fn open() -> Result<Self> {
        Ok(Self {
            listener: TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
            token: random_token()?.into(),
        })
    }

    /// The port and token a caller has to know.
    pub(crate) fn address(&self) -> Result<(u16, String)> {
        Ok((self.listener.local_addr()?.port(), self.token.to_string()))
    }
}

pub(crate) fn own_path(home: &Path) -> PathBuf {
    home.join(".multibot")
        .join(format!("{PREFIX}{}{SUFFIX}", std::process::id()))
}

pub(crate) fn paths(home: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(home.join(".multibot"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(PREFIX) && name.ends_with(SUFFIX)
        })
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

/// Reads an endpoint and removes it when its process is gone. The desktop kills its daemon, so a
/// file that outlived it is normal, and Windows takes two seconds to refuse a closed port.
fn live_endpoint(path: &Path) -> std::io::Result<Endpoint> {
    let wire = std::fs::read(path)?;
    match serde_json::from_slice::<Endpoint>(&wire) {
        Ok(endpoint) if is_pid_alive(endpoint.pid) => Ok(endpoint),
        _ => {
            let _ = std::fs::remove_file(path);
            Err(Error::from(ErrorKind::NotFound))
        }
    }
}

pub(crate) async fn connect(path: &Path) -> std::io::Result<TcpStream> {
    let endpoint = live_endpoint(path)?;
    match TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port)).await {
        Ok(mut stream) => {
            let hello = format!("{}\n", endpoint.token);
            stream.write_all(hello.as_bytes()).await?;
            Ok(stream)
        }
        Err(error) => {
            if error.kind() == ErrorKind::ConnectionRefused {
                let _ = std::fs::remove_file(path);
            }
            Err(error)
        }
    }
}

pub(crate) async fn bind(home: &Path) -> Result<(TokenListener, SocketGuard)> {
    create_private_dir(&home.join(".multibot"))?;
    for path in paths(home) {
        let _ = live_endpoint(&path);
    }
    let listener = TokenListener::open().await?;
    let (port, token) = listener.address()?;
    let endpoint = Endpoint {
        port,
        token,
        pid: std::process::id(),
    };
    let path = own_path(home);
    write_atomic(&path, &serde_json::to_vec(&endpoint)?)?;
    Ok((listener, SocketGuard(path)))
}

impl Listener for TokenListener {
    type Stream = TcpStream;

    async fn accept(&self) -> std::io::Result<TcpStream> {
        loop {
            match self.listener.accept().await {
                Ok((stream, _)) => {
                    // Live text arrives in small lines, which TCP would otherwise hold back.
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                // Windows reports a caller that hung up while it waited. The port still works.
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                    ) => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn token(&self) -> Option<Arc<str>> {
        Some(self.token.clone())
    }
}

/// 32 bytes from the operating system's generator, as hex.
fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    fill_random(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(windows)]
fn fill_random(bytes: &mut [u8; 32]) -> Result<()> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut std::ffi::c_void,
            buffer: *mut u8,
            length: u32,
            flags: u32,
        ) -> i32;
    }

    // SAFETY: the buffer is 32 writable bytes, and this flag takes a null algorithm.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    ensure!(status == 0, "Windows gave no random bytes ({status:#x})");
    Ok(())
}

#[cfg(not(windows))]
fn fill_random(bytes: &mut [u8; 32]) -> Result<()> {
    use std::io::Read;
    let read = std::fs::File::open("/dev/urandom")?.read(bytes)?;
    ensure!(read == bytes.len(), "No random bytes");
    Ok(())
}
