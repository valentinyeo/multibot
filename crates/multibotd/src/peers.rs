//! Peer hosts: the user's other Multibot VPSes.
//!
//! Desktop shares the SSH hosts the user already configured, so `multibotd sessions` can list a
//! peer's chats and route `sessions send <host>:<id>` over the passwordless SSH that already
//! works between the boxes. Nothing here trusts that input: every field is re-validated before it
//! reaches an `ssh` argument, and no dynamic value is ever placed in a shell argument.

use crate::process::platform::{apply_no_window, ssh_program};
use anyhow::{Context, Result, ensure};
use multibot_proto::PeerHost;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// One SSH argument list and one JSON request: the wire stays far below this.
const MAX_PEER_WIRE_BYTES: usize = 512 * 1024;

fn registry_path(home: &Path) -> PathBuf {
    home.join(".multibot/peers.json")
}

fn endpoint(peer: &PeerHost) -> (String, String, u16) {
    (peer.hostname.to_ascii_lowercase(), peer.user.clone(), peer.port)
}

/// Anything that would break `ssh` argv parsing, smuggle an option, or split a line is rejected
/// here, at the boundary, before any of it reaches a command.
pub(crate) fn validate_peer(peer: &PeerHost) -> bool {
    !peer.name.trim().is_empty()
        && peer.name.len() <= 128
        && !peer.name.chars().any(char::is_control)
        && !peer.hostname.is_empty()
        && peer.hostname.len() <= 253
        && !peer.hostname.starts_with('-')
        && !peer
            .hostname
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        && !peer.user.is_empty()
        && peer.user.len() <= 64
        && !peer.user.starts_with('-')
        && !peer.user.chars().any(|c| c.is_control() || c.is_whitespace())
        && peer.port > 0
        && peer.identity_file.as_deref().is_none_or(|path| {
            !path.trim().is_empty() && !path.starts_with('-') && !path.chars().any(char::is_control)
        })
}

fn validate_self_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

/// Which host a `sessions send` target belongs to.
#[derive(Debug)]
pub(crate) enum TargetScope<'a> {
    /// `<this host>:<target>`: the prefix names the daemon the CLI already talks to.
    Local(&'a str),
    /// `<peer host>:<target>`: the target lives on another VPS.
    Peer { peer: PeerHost, target: &'a str },
    /// No known host prefix, so the target is a bare id or title that may live anywhere.
    SearchAll(&'a str),
}

/// The peer hosts one daemon knows about, persisted so a `sessions` call needs no Desktop round
/// trip.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PeerRegistry {
    #[serde(default)]
    pub(crate) self_name: String,
    #[serde(default)]
    pub(crate) peers: Vec<PeerHost>,
}

impl PeerRegistry {
    /// Writes the hosts Desktop just shared. Invalid rows are dropped instead of failing the
    /// whole sync: one broken host row must not cost the user every other peer.
    pub(crate) fn save(home: &Path, self_name: String, peers: Vec<PeerHost>) -> Result<()> {
        ensure!(
            validate_self_name(&self_name),
            "Invalid host name for peer sync"
        );
        let mut seen = HashSet::new();
        let peers: Vec<PeerHost> = peers
            .into_iter()
            .filter(validate_peer)
            .filter(|peer| seen.insert(endpoint(peer)))
            .collect();
        let directory = home.join(".multibot");
        create_private_dir(&directory)?;
        let wire = serde_json::to_vec(&PeerRegistry {
            self_name: self_name.trim().to_string(),
            peers,
        })?;
        write_atomic(&registry_path(home), &wire)
    }

    /// Never fails: a missing or garbled file just means no peer is known yet.
    pub(crate) fn load(home: &Path) -> Self {
        let Ok(wire) = std::fs::read(registry_path(home)) else {
            return Self::default();
        };
        let Ok(registry) = serde_json::from_slice::<PeerRegistry>(&wire) else {
            return Self::default();
        };
        Self {
            self_name: if validate_self_name(&registry.self_name) {
                registry.self_name.trim().to_string()
            } else {
                String::new()
            },
            peers: registry.peers.into_iter().filter(validate_peer).collect(),
        }
    }

    pub(crate) fn find_peer(&self, name: &str) -> Option<&PeerHost> {
        self.peers
            .iter()
            .find(|peer| peer.name.eq_ignore_ascii_case(name) || peer.hostname.eq_ignore_ascii_case(name))
    }

    /// Splits `<host>:<target>` only when the prefix names this host or a configured peer, so a
    /// title such as `Meeting: Growth Retro` stays a whole title.
    pub(crate) fn split_target<'a>(&self, raw: &'a str) -> TargetScope<'a> {
        let Some((prefix, target)) = raw.split_once(':') else {
            return TargetScope::SearchAll(raw);
        };
        if target.is_empty() {
            return TargetScope::SearchAll(raw);
        }
        if !self.self_name.is_empty() && self.self_name.eq_ignore_ascii_case(prefix) {
            return TargetScope::Local(target);
        }
        match self.find_peer(prefix) {
            Some(peer) => TargetScope::Peer {
                peer: peer.clone(),
                target,
            },
            None => TargetScope::SearchAll(raw),
        }
    }

    /// The sender handle a peer receives, carrying the host it lives on so its reply can be
    /// routed back. A CLI caller or an already-qualified handle is passed through untouched.
    pub(crate) fn format_remote_from(&self, local_from: &str) -> String {
        if local_from.is_empty()
            || local_from == "CLI"
            || self.self_name.is_empty()
            || local_from.contains(':')
        {
            local_from.to_string()
        } else {
            format!("{}:{}", self.self_name, local_from)
        }
    }
}

pub(crate) fn create_private_dir(directory: &Path) -> Result<()> {
    if directory.exists() {
        let metadata = std::fs::symlink_metadata(directory)?;
        ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "The Multibot directory is redirected"
        );
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(directory)
            .with_context(|| format!("Cannot create {}", directory.display()))?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir(directory)
        .with_context(|| format!("Cannot create {}", directory.display()))?;
    Ok(())
}

/// A crash mid-write must never leave a half-parsed file behind.
pub(crate) fn write_atomic(path: &Path, wire: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        let written = file.write_all(wire);
        if let Err(error) = written.and_then(|()| file.sync_all()) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }
    }
    #[cfg(not(unix))]
    if let Err(error) = std::fs::write(&temporary, wire) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error.into());
    }
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })?;
    Ok(())
}

/// One peer request, answered on the peer's own daemon. Every variant reaches local sockets
/// only, so a peer can never hand work back to a third host and loop.
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum PeerRpcRequest {
    ListLocal,
    SendLocal {
        from: String,
        target: String,
        text: String,
        #[serde(default)]
        depth: Option<u8>,
        #[serde(default)]
        from_user: bool,
    },
    /// Run one room turn here: that bot lives on this host, the room does not.
    RoomTurn {
        turn: crate::rooms::RoomTurn,
        target_session_id: String,
        prompt: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    /// Post one finished room reply into the room on the host that owns it.
    RoomReply {
        turn: crate::rooms::RoomTurn,
        text: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub(crate) enum PeerRpcReply {
    List {
        sessions: Vec<multibot_proto::SessionSummary>,
    },
    Sent {
        detail: String,
    },
    Error {
        message: String,
    },
}

/// Asks only the named peers for their sessions, in parallel. An unknown or offline peer is
/// skipped: one unreachable box must never break a room on this host.
#[cfg(unix)]
#[cold]
#[inline(never)]
pub(crate) async fn peer_sessions_of(
    home: &Path,
    names: &[String],
    timeout: std::time::Duration,
) -> Vec<(String, Vec<multibot_proto::SessionSummary>)> {
    let registry = PeerRegistry::load(home);
    let mut tasks = tokio::task::JoinSet::new();
    for name in names {
        let Some(peer) = registry.find_peer(name).cloned() else {
            continue;
        };
        tasks.spawn(async move {
            let reply = call_peer(&peer, &PeerRpcRequest::ListLocal, timeout).await;
            (peer, reply)
        });
    }
    let mut found = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let Ok((peer, Ok(PeerRpcReply::List { sessions }))) = joined else {
            continue;
        };
        found.push((peer.name, sessions));
    }
    found
}

/// Builds the `ssh` argv for one peer request. The caller validates `peer` first.
fn build_peer_rpc_ssh_args(peer: &PeerHost) -> Vec<String> {
    let mut args = [
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=5",
        "-o",
        "StrictHostKeyChecking=accept-new",
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(path) = &peer.identity_file {
        // Without `IdentitiesOnly`, ssh offers every agent key first and can prompt to unlock it.
        args.extend(["-o", "IdentitiesOnly=yes", "-i", path.as_str()].map(str::to_owned));
    }
    args.extend([
        "-p".to_owned(),
        peer.port.to_string(),
        "--".to_owned(),
        format!("{}@{}", peer.user, peer.hostname),
        "~/.multibot/multibotd".to_owned(),
        "sessions".to_owned(),
        "peer-rpc".to_owned(),
    ]);
    args
}

/// Asks one peer to do one thing over SSH. Every dynamic value travels as a JSON line on stdin;
/// the remote command is a fixed string, so no message text or name can reach a shell.
pub(crate) async fn call_peer(
    peer: &PeerHost,
    request: &PeerRpcRequest,
    timeout: std::time::Duration,
) -> Result<PeerRpcReply> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    ensure!(validate_peer(peer), "Invalid peer host");
    let mut wire = serde_json::to_vec(request)?;
    ensure!(
        wire.len() <= MAX_PEER_WIRE_BYTES,
        "Peer request is too large"
    );
    wire.push(b'\n');
    let mut command = tokio::process::Command::new(ssh_program());
    apply_no_window(&mut command);
    let mut child = command
        .args(build_peer_rpc_ssh_args(peer))
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Cannot run ssh for peer {}", peer.name))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&wire).await;
        let _ = stdin.shutdown().await;
    }
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Peer {} did not answer within {}s",
                peer.name,
                timeout.as_secs()
            )
        })?
        .with_context(|| format!("ssh to peer {} failed", peer.name))?;
    ensure!(
        output.stdout.len() <= MAX_PEER_WIRE_BYTES,
        "Peer {} answered with too much data",
        peer.name
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Some(reply) = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| serde_json::from_str::<PeerRpcReply>(line.trim()).ok())
    {
        return Ok(reply);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    if message.is_empty() {
        anyhow::bail!("Peer {} gave no usable answer", peer.name);
    }
    anyhow::bail!("Peer {}: {message}", peer.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, hostname: &str, user: &str, port: u16) -> PeerHost {
        PeerHost {
            name: name.into(),
            hostname: hostname.into(),
            user: user.into(),
            port,
            identity_file: None,
        }
    }

    fn registry() -> PeerRegistry {
        PeerRegistry {
            self_name: "VPS Contabo".into(),
            peers: vec![
                host("VPS Hetzner", "hetzner.example", "dev", 22),
                host("Inne CRO", "cro.example", "root", 2222),
            ],
        }
    }

    fn temporary_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "multibot-peers-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn peer_validation_rejects_options_whitespace_control_characters_and_empty_fields() {
        assert!(validate_peer(&host("VPS Hetzner", "hetzner.example", "dev", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "-oProxyCommand=x", "dev", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "hetzner example", "dev", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "hetzner\n.example", "dev", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "hetzner.example", "-dev", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "hetzner.example", "de v", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "hetzner.example", "dev", 0)));
        assert!(!validate_peer(&host("  ", "hetzner.example", "dev", 22)));
        assert!(!validate_peer(&host("VPS\tHetzner", "hetzner.example", "dev", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "", "dev", 22)));
        assert!(!validate_peer(&host("VPS Hetzner", "hetzner.example", "", 22)));
        assert!(!validate_peer(&host(
            "x".repeat(200).as_str(),
            "hetzner.example",
            "dev",
            22
        )));
        let keyed = |path: &str| PeerHost {
            identity_file: Some(path.into()),
            ..host("VPS Hetzner", "hetzner.example", "dev", 22)
        };
        assert!(validate_peer(&keyed("C:/Users/Example User/key")));
        for path in ["", " ", "-oProxyCommand=x", "key\nProxyCommand=x"] {
            assert!(!validate_peer(&keyed(path)), "{path:?}");
        }
    }

    #[test]
    fn peer_rpc_ssh_args_use_only_the_configured_key() {
        let keyless = host("Inne CRO", "cro.example", "root", 2222);
        let keyed = PeerHost {
            identity_file: Some("C:/Users/Example User/key".into()),
            ..keyless.clone()
        };
        let options = [
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "StrictHostKeyChecking=accept-new",
        ];
        let identity = ["-o", "IdentitiesOnly=yes", "-i", "C:/Users/Example User/key"];
        let command = [
            "-p",
            "2222",
            "--",
            "root@cro.example",
            "~/.multibot/multibotd",
            "sessions",
            "peer-rpc",
        ];
        assert_eq!(
            build_peer_rpc_ssh_args(&keyed),
            [&options[..], &identity, &command].concat()
        );
        assert_eq!(
            build_peer_rpc_ssh_args(&keyless),
            [&options[..], &command].concat()
        );
    }

    #[test]
    fn saved_peers_round_trip_private_and_skip_invalid_rows() {
        let home = temporary_home("round-trip");
        let peers = vec![
            host("VPS Hetzner", "hetzner.example", "dev", 22),
            host("Hetzner mirror", "HETZNER.example", "dev", 22),
            host("Bad host", "-oProxyCommand=x", "dev", 22),
            host("Inne CRO", "cro.example", "root", 2222),
        ];
        PeerRegistry::save(&home, " VPS Contabo ".into(), peers).unwrap();
        let saved = PeerRegistry::load(&home);
        assert_eq!(saved.self_name, "VPS Contabo");
        assert_eq!(
            saved.peers,
            vec![
                host("VPS Hetzner", "hetzner.example", "dev", 22),
                host("Inne CRO", "cro.example", "root", 2222),
            ]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(registry_path(&home))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(PeerRegistry::save(&home, "   ".into(), Vec::new()).is_err());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_missing_or_garbled_registry_reads_as_no_peers() {
        let home = temporary_home("garbled");
        assert_eq!(PeerRegistry::load(&home), PeerRegistry::default());
        std::fs::create_dir_all(home.join(".multibot")).unwrap();
        std::fs::write(registry_path(&home), b"{not json").unwrap();
        assert_eq!(PeerRegistry::load(&home), PeerRegistry::default());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn send_targets_split_only_on_a_known_host_prefix() {
        let registry = registry();
        assert!(matches!(
            registry.split_target("VPS Contabo:abc-123"),
            TargetScope::Local("abc-123")
        ));
        assert!(matches!(
            registry.split_target("vps contabo:abc-123"),
            TargetScope::Local("abc-123")
        ));
        match registry.split_target("VPS Hetzner:8ba97a3b") {
            TargetScope::Peer { peer, target } => {
                assert_eq!(peer.hostname, "hetzner.example");
                assert_eq!(target, "8ba97a3b");
            }
            other => panic!("expected a peer target, got {other:?}"),
        }
        assert!(matches!(
            registry.split_target("cro.example:8ba97a3b"),
            TargetScope::Peer { .. }
        ));
        assert!(matches!(
            registry.split_target("8ba97a3b-0d1f"),
            TargetScope::SearchAll("8ba97a3b-0d1f")
        ));
        // A title with a colon is a title, never a host.
        assert!(matches!(
            registry.split_target("Meeting: Growth Retro"),
            TargetScope::SearchAll("Meeting: Growth Retro")
        ));
        assert!(matches!(
            registry.split_target("VPS Hetzner:"),
            TargetScope::SearchAll("VPS Hetzner:")
        ));
    }

    #[test]
    fn remote_senders_carry_their_host_but_cli_and_qualified_ones_do_not() {
        let registry = registry();
        assert_eq!(registry.format_remote_from("abc-123"), "VPS Contabo:abc-123");
        assert_eq!(registry.format_remote_from("CLI"), "CLI");
        assert_eq!(registry.format_remote_from(""), "");
        assert_eq!(
            registry.format_remote_from("VPS Hetzner:abc-123"),
            "VPS Hetzner:abc-123"
        );
        assert_eq!(
            PeerRegistry::default().format_remote_from("abc-123"),
            "abc-123"
        );
    }
}
