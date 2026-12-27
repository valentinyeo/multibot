//! The hub's loopback port, described by `~/.multibot/hub.tcp.json`.
//!
//! Every user of the computer can open the port, so a caller proves with the token that it can
//! read this user's profile. Only the holder of `hub.lock` writes or removes the file: a client
//! that cleaned up after a stale hub could otherwise remove the file of the next one.

use crate::{
    host_bridge_client::try_lock,
    peers::write_atomic,
    process::platform::is_pid_alive,
    sessions::{SocketGuard, transport::tcp::TokenListener},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    net::{Ipv4Addr, TcpStream},
    path::Path,
    time::{Duration, Instant},
};

pub(super) const LOCK: &str = "hub.lock";
const ENDPOINT: &str = "hub.tcp.json";
/// Windows takes two seconds to refuse a closed port. A live hub answers at once.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
    pid: u32,
    binary_hash: String,
}

/// Opens the port and publishes it. The caller holds the lock.
pub(super) async fn bind(root: &Path, hash: &str) -> Result<(TokenListener, SocketGuard)> {
    let listener = TokenListener::open().await?;
    let (port, token) = listener.address()?;
    let endpoint = Endpoint {
        port,
        token,
        pid: std::process::id(),
        binary_hash: hash.to_owned(),
    };
    let path = root.join(ENDPOINT);
    write_atomic(&path, &serde_json::to_vec(&endpoint)?)?;
    Ok((listener, SocketGuard(path)))
}

/// Connects to the published hub. `None` means it is making way for the binary with `hash`.
pub(super) fn dial(
    root: &Path,
    hash: &str,
    projects_dir: Option<&str>,
    deadline: Instant,
) -> Result<Option<TcpStream>> {
    let endpoint: Endpoint = serde_json::from_slice(&std::fs::read(root.join(ENDPOINT))?)?;
    ensure!(is_pid_alive(endpoint.pid), "The hub is gone");
    let address = (Ipv4Addr::LOCALHOST, endpoint.port).into();
    let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    ensure!(!remaining.is_zero(), "Hub startup deadline elapsed");
    stream.set_read_timeout(Some(remaining))?;
    stream.set_write_timeout(Some(remaining))?;
    stream.set_nodelay(true)?;
    let mut hello = json!({
        "__hub_op": "handshake",
        "auth": endpoint.token,
        "binary_hash": hash,
    });
    if let Some(dir) = projects_dir {
        hello["projects_dir"] = dir.into();
    }
    if !super::greet(&stream, &hello, hash)? {
        return Ok(None);
    }
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok(Some(stream))
}

/// Removes what a hub that crashed left behind. Returns whether a new one can start, which is
/// never the case while a hub holds the lock.
pub(super) fn clear_abandoned(root: &Path) -> Result<bool> {
    let Some(_lock) = try_lock(&root.join(LOCK))? else {
        return Ok(false);
    };
    // The next hub replaces a file that cannot be removed.
    let _ = std::fs::remove_file(root.join(ENDPOINT));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        path::PathBuf,
    };

    const HASH: &str = "aaaaaaaaaaaa";
    const LIMIT: Duration = Duration::from_secs(30);

    /// The `.multibot` folder of a new, empty home.
    fn temporary_root(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("mb-hub-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let root = home.join(".multibot");
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn endpoint(root: &Path) -> Endpoint {
        serde_json::from_slice(&std::fs::read(root.join(ENDPOINT)).unwrap()).unwrap()
    }

    struct Device(BufReader<TcpStream>);

    impl Device {
        fn connect(root: &Path) -> Self {
            let deadline = Instant::now() + LIMIT;
            loop {
                if let Ok(Some(stream)) = dial(root, HASH, None, deadline) {
                    stream.set_read_timeout(Some(LIMIT)).unwrap();
                    return Self(BufReader::new(stream));
                }
                assert!(Instant::now() < deadline, "the hub does not answer");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn send(&mut self, request: Value) {
            let line = format!("{request}\n");
            self.0.get_mut().write_all(line.as_bytes()).unwrap();
        }

        /// The next event of this kind.
        fn event(&mut self, name: &str) -> Value {
            loop {
                let mut line = String::new();
                assert!(self.0.read_line(&mut line).unwrap() > 0, "no {name}");
                let event: Value = serde_json::from_str(&line).unwrap();
                assert_ne!(event["event"], "error", "{event}");
                if event["event"] == name {
                    return event;
                }
            }
        }

        /// Returns once the hub handled everything sent before.
        fn settle(&mut self) {
            self.send(json!({"op":"ping","nonce":1}));
            self.event("pong");
        }
    }

    #[test]
    fn two_devices_share_one_loopback_hub_and_strangers_do_not() {
        let root = temporary_root("shared");
        let hub_root = root.clone();
        let hub =
            std::thread::spawn(move || super::super::host(&hub_root, HASH, bind(&hub_root, HASH)));
        let (mut laptop, mut phone) = (Device::connect(&root), Device::connect(&root));
        for device in [&mut laptop, &mut phone] {
            device.send(json!({"op":"watch_directory"}));
            device.settle();
        }

        // What one device does reaches both.
        let home = root.parent().unwrap();
        phone.send(json!({"op":"spawn_session","agent":"codex","cwd":home,"title":"Before"}));
        let session = phone.event("session_spawned")["session"].clone();
        assert_eq!(
            laptop.event("session_spawned")["session"]["id"],
            session["id"]
        );
        phone.send(json!({
            "op": "rename_session",
            "session_id": session["id"],
            "agent": "codex",
            "source_path": session["source_path"],
            "title": "After",
        }));
        for device in [&mut laptop, &mut phone] {
            assert_eq!(device.event("session_updated")["session"]["title"], "After");
        }

        let published = endpoint(&root);
        assert_eq!(published.pid, std::process::id());
        assert_eq!(published.binary_hash, HASH);
        assert_eq!(published.token.len(), 64);
        let greeting = |token: &str| {
            json!({"__hub_op":"handshake","auth":token,"binary_hash":"bbbbbbbbbbbb"})
        };
        let ping = json!({"op":"ping","nonce":2});
        for first in [
            format!("{ping}\n"),
            format!("{}\n", json!({"__hub_op":"replace"})),
            format!("{}\n{ping}\n", greeting(&"0".repeat(64))),
            format!("{}\n", greeting(&published.token[..63])),
            format!("{}\n", json!({"auth":published.token,"op":"ping","nonce":2})),
            "x".repeat(super::super::MAX_GREETING_BYTES as usize),
        ] {
            let mut stranger =
                TcpStream::connect((Ipv4Addr::LOCALHOST, published.port)).unwrap();
            stranger.set_read_timeout(Some(LIMIT)).unwrap();
            stranger.write_all(first.as_bytes()).unwrap();
            let mut answer = Vec::new();
            let end = stranger.read_to_end(&mut answer);
            // Windows resets a connection that is closed with unread input.
            let timed_out = end.is_err_and(|error| {
                matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                )
            });
            assert!(!timed_out && answer.is_empty(), "{first:.80}");
        }
        // Their different hash did not retire the hub either.
        laptop.settle();
        phone.settle();

        // An updated client does, and the hub takes its file with it.
        let _ = dial(&root, "bbbbbbbbbbbb", None, Instant::now() + LIMIT);
        assert!(hub.join().unwrap().unwrap(), "a newer binary takes over");
        assert!(!root.join(ENDPOINT).exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn only_the_lock_holder_replaces_a_stale_endpoint() {
        let root = temporary_root("stale");
        let path = root.join(ENDPOINT);
        let closed = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = closed.local_addr().unwrap().port();
        let publish = |pid: u32| {
            let endpoint = Endpoint {
                port,
                token: "t".into(),
                pid,
                binary_hash: HASH.into(),
            };
            std::fs::write(&path, serde_json::to_vec(&endpoint).unwrap()).unwrap();
        };
        let deadline = Instant::now() + LIMIT;

        // The port still accepts, so only the dead process can give this one away.
        publish(u32::MAX / 2);
        assert!(dial(&root, HASH, None, deadline).is_err());
        drop(closed);
        // Windows may give the number of the dead hub to another process.
        publish(std::process::id());
        assert!(dial(&root, HASH, None, deadline).is_err());
        assert!(path.exists(), "a client must not remove it");

        let hub = try_lock(&root.join(LOCK)).unwrap().unwrap();
        assert!(!clear_abandoned(&root).unwrap());
        assert!(path.exists());
        drop(hub);
        assert!(clear_abandoned(&root).unwrap());
        assert!(!path.exists());

        std::fs::write(&path, "{").unwrap();
        assert!(dial(&root, HASH, None, deadline).is_err());
        let (_listener, guard) = bind(&root, HASH).await.unwrap();
        assert_eq!(endpoint(&root).binary_hash, HASH);
        drop(guard);
        assert!(!path.exists());
        std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }
}
