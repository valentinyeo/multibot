//! The laptop's side of `host_bridge`: keeps one SSH connection to each configured server and runs
//! the host helper commands that arrive over it.
//!
//! It is a process of its own, so closing, updating or crashing the desktop app does not cut agents
//! off. `multibot-core` has the desktop's own SSH code, but the daemon does not link that crate.

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) use windows::run;

use crate::host_helper::HostHelper;
use anyhow::{Result, bail};
use multibot_proto::{
    ClientRequest, HostHelperCommand, MAX_HOST_HELPER_REPLY_BYTES, ServerEvent, build_version,
    decode_line, encode_line,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc};

const FIRST_RETRY: Duration = Duration::from_secs(2);
const LAST_RETRY: Duration = Duration::from_secs(30);

/// One entry of `ssh_hosts` in the desktop's `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
struct Host {
    hostname: String,
    #[serde(default)]
    user: String,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default)]
    identity_file: Option<String>,
}

fn default_port() -> u16 {
    22
}

impl Host {
    /// Applies the rules of `multibot_core::daemon_client::validate_ssh_host`, so no setting can
    /// pass an option to `ssh`.
    fn checked(self) -> Option<Self> {
        let clean = |text: &str, allowed: &[u8]| {
            !text.starts_with('-')
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || allowed.contains(&byte))
        };
        let host = Self {
            hostname: self.hostname.trim().to_owned(),
            user: self.user.trim().to_owned(),
            port: self.port,
            identity_file: self.identity_file.map(|path| path.trim().to_owned()),
        };
        let valid = host.port != 0
            && !host.hostname.is_empty()
            && clean(&host.hostname, b".-_:[]")
            && clean(&host.user, b".-_")
            && host.identity_file.as_deref().is_none_or(|path| {
                !path.is_empty() && !path.starts_with('-') && !path.chars().any(char::is_control)
            });
        valid.then_some(host)
    }

    fn ssh_args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "BatchMode=yes",
            "StrictHostKeyChecking=accept-new",
            "ConnectTimeout=10",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
        ]
        .iter()
        .flat_map(|option| ["-o".to_owned(), (*option).to_owned()])
        .collect();
        if let Some(path) = &self.identity_file {
            args.extend(["-i".to_owned(), path.clone()]);
        }
        let target = if self.user.is_empty() {
            self.hostname.clone()
        } else {
            format!("{}@{}", self.user, self.hostname)
        };
        args.extend([
            "-p".to_owned(),
            self.port.to_string(),
            "--".to_owned(),
            target,
            r#""$HOME/.multibot/multibotd" --stdio"#.to_owned(),
        ]);
        args
    }
}

/// Reads the servers from the desktop's settings. An unusable entry is skipped, and two entries for
/// the same account on the same server share one connection.
fn configured_hosts(settings: &str) -> Result<Vec<Host>> {
    #[derive(Deserialize)]
    struct Settings {
        #[serde(default)]
        ssh_hosts: Vec<Value>,
    }
    let settings: Settings = serde_json::from_str(settings)?;
    let mut seen = HashSet::new();
    Ok(settings
        .ssh_hosts
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<Host>(entry).ok()?.checked())
        .filter(|host| seen.insert((host.hostname.to_lowercase(), host.user.clone(), host.port)))
        .collect())
}

/// Doubles the wait after each short connection and starts over after one that held.
fn retry_delay(previous: Option<Duration>, connected: Duration) -> Duration {
    match previous {
        Some(previous) if connected < LAST_RETRY => (previous * 2).min(LAST_RETRY),
        _ => FIRST_RETRY,
    }
}

/// Takes the lock that makes this the only bridge. `None` means another process holds it. Windows
/// and Linux release it with the file, even after a crash.
fn try_lock(path: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Registers `machine` with the daemon behind `input` and `output`, then answers its calls until
/// the connection ends. `calls` holds a permit for each command that is still running.
async fn serve_link(
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
    machine: &str,
    home: &Path,
    helper: &HostHelper,
    calls: &Arc<Semaphore>,
) -> Result<()> {
    let hello = encode_line(&ClientRequest::Hello {
        client_version: build_version().into(),
        queue_snapshots: false,
    })?;
    let register = encode_line(&ClientRequest::HostHelperRegister {
        machine: machine.into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        daemon_version: build_version().into(),
    })?;
    output.write_all((hello + &register).as_bytes()).await?;
    output.flush().await?;

    let (replies, mut results) = mpsc::unbounded_channel();
    let mut running = HashMap::new();
    let mut lines = BufReader::new(input).lines();
    loop {
        let reply = tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    bail!("The server closed the connection");
                };
                match decode_line(&line) {
                    Ok(ServerEvent::HostHelperCall { id, command, .. }) => {
                        let Ok(permit) = calls.clone().try_acquire_owned() else {
                            let busy = "The laptop is busy; retry shortly".to_owned();
                            let _ = replies.send(ServerEvent::HostHelperResult {
                                id,
                                ok: false,
                                data: None,
                                error: Some(busy),
                            });
                            continue;
                        };
                        running.insert(id.clone(), permit);
                        match command {
                            // Chats may always talk to each other. Only the diagnostics are opt-in.
                            HostHelperCommand::SessionsList
                            | HostHelperCommand::SessionsSend { .. } => {
                                answer_sessions(id, command, home.to_owned(), replies.clone());
                            }
                            _ => helper.dispatch(id, command, machine, replies.clone()),
                        }
                        continue;
                    }
                    // Such as a daemon that is too old to know this request.
                    Ok(ServerEvent::Error { code, message }) => bail!("{code}: {message}"),
                    // Room messages go to every connection.
                    _ => continue,
                }
            }
            Some(result) = results.recv() => result,
        };
        if let ServerEvent::HostHelperResult {
            id,
            ok,
            data,
            error,
        } = reply
        {
            let line = reply_line(&id, ok, data, error)?;
            output.write_all(line.as_bytes()).await?;
            output.flush().await?;
            running.remove(&id);
        }
    }
}

fn answer_sessions(
    id: String,
    command: HostHelperCommand,
    home: PathBuf,
    replies: mpsc::UnboundedSender<ServerEvent>,
) {
    tokio::spawn(async move {
        let (ok, data, error) = match crate::sessions::answer_bridge(&home, command).await {
            Ok(data) => (true, Some(data), None),
            Err(error) => (false, None, Some(format!("{error:#}"))),
        };
        let _ = replies.send(ServerEvent::HostHelperResult {
            id,
            ok,
            data,
            error,
        });
    });
}

fn reply_line(id: &str, ok: bool, data: Option<Value>, error: Option<String>) -> Result<String> {
    let line = encode_line(&ClientRequest::HostHelperReply {
        id: id.into(),
        ok,
        data,
        error,
    })?;
    if line.len() <= MAX_HOST_HELPER_REPLY_BYTES {
        return Ok(line);
    }
    Ok(encode_line(&ClientRequest::HostHelperReply {
        id: id.into(),
        ok: false,
        data: None,
        error: Some(format!(
            "The result is {} bytes and the limit is {MAX_HOST_HELPER_REPLY_BYTES}",
            line.len()
        )),
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{DuplexStream, Lines, ReadHalf};

    fn host(hostname: &str, user: &str) -> Host {
        Host {
            hostname: hostname.into(),
            user: user.into(),
            port: 22,
            identity_file: None,
        }
    }

    #[test]
    fn settings_become_one_host_per_account() {
        let settings = json!({
            "theme": "night",
            "ssh_hosts": [
                {"name": "VPS Hetzner", "hostname": "10.0.0.1", "user": "valentin", "port": 22},
                {"name": "Inne CRO", "hostname": "10.0.0.1", "user": "inne"},
                {"name": "Copy", "hostname": " 10.0.0.1 ", "user": "valentin", "port": 22,
                    "identity_file": "~/.ssh/other"},
                {"name": "Contabo", "hostname": "VPS.example", "user": "", "port": 2222,
                    "identity_file": " C:/Users/Example User/key "},
                {"name": "Same", "hostname": "vps.EXAMPLE", "user": "", "port": 2222},
            ],
        });
        assert_eq!(
            configured_hosts(&settings.to_string()).unwrap(),
            [
                host("10.0.0.1", "valentin"),
                host("10.0.0.1", "inne"),
                Host {
                    hostname: "VPS.example".into(),
                    user: String::new(),
                    port: 2222,
                    identity_file: Some("C:/Users/Example User/key".into()),
                },
            ]
        );
        assert!(configured_hosts("{}").unwrap().is_empty());
        assert!(configured_hosts("{\"ssh_hosts\": [").is_err());
    }

    #[test]
    fn an_unsafe_host_is_skipped_without_losing_the_others() {
        let settings = json!({"ssh_hosts": [
            {"hostname": "-oProxyCommand=evil", "user": "a"},
            {"hostname": "a@b", "user": "a"},
            {"hostname": "a b", "user": "a"},
            {"hostname": "", "user": "a"},
            {"hostname": "ok", "user": "-l"},
            {"hostname": "ok", "user": "a;id"},
            {"hostname": "ok", "user": "a", "port": 0},
            {"hostname": "ok", "user": "a", "identity_file": "-oProxyCommand=evil"},
            {"hostname": "ok", "user": "a", "identity_file": "/key\nProxyCommand=id"},
            {"hostname": "ok", "user": "a", "identity_file": " "},
            "not a host",
            {"hostname": "good", "user": "a"},
        ]});
        assert_eq!(
            configured_hosts(&settings.to_string()).unwrap(),
            [host("good", "a")]
        );
    }

    #[test]
    fn ssh_gets_the_key_the_port_and_a_target_it_cannot_read_as_an_option() {
        let mut vps = host("10.0.0.1", "valentin");
        vps.port = 2222;
        vps.identity_file = Some("C:/Users/Example User/key".into());
        let args = vps.ssh_args();
        for option in ["BatchMode=yes", "ServerAliveInterval=15", "ServerAliveCountMax=3"] {
            assert!(args.windows(2).any(|pair| pair == ["-o", option]));
        }
        let tail = &args[args.len() - 7..];
        assert_eq!(
            tail,
            [
                "-i",
                "C:/Users/Example User/key",
                "-p",
                "2222",
                "--",
                "valentin@10.0.0.1",
                r#""$HOME/.multibot/multibotd" --stdio"#,
            ]
        );

        let args = host("vps", "").ssh_args();
        assert!(!args.contains(&"-i".to_owned()));
        assert_eq!(args[args.len() - 2], "vps");
    }

    #[test]
    fn retries_slow_down_until_a_connection_holds() {
        let mut delay = None;
        let mut waits = Vec::new();
        for _ in 0..6 {
            delay = Some(retry_delay(delay, Duration::from_secs(1)));
            waits.push(delay.unwrap().as_secs());
        }
        assert_eq!(waits, [2, 4, 8, 16, 30, 30]);
        assert_eq!(retry_delay(delay, Duration::from_secs(60)), FIRST_RETRY);
    }

    #[test]
    fn only_one_process_can_hold_the_lock() {
        let path = std::env::temp_dir().join(format!("mb-host-bridge-{}.lock", std::process::id()));
        let held = try_lock(&path).unwrap();
        assert!(held.is_some());
        assert!(try_lock(&path).unwrap().is_none());
        drop(held);
        assert!(try_lock(&path).unwrap().is_some());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_reply_over_the_limit_becomes_an_error() {
        let huge = json!({"data_base64": "x".repeat(MAX_HOST_HELPER_REPLY_BYTES)});
        let line = reply_line("c1", true, Some(huge), None).unwrap();
        assert!(line.len() < 200);
        let ClientRequest::HostHelperReply {
            id,
            ok,
            data,
            error,
        } = decode_line(&line).unwrap()
        else {
            panic!("not a reply");
        };
        assert_eq!((id.as_str(), ok, data), ("c1", false, None));
        assert!(error.unwrap().contains("limit"));
    }

    async fn next_request(lines: &mut Lines<BufReader<ReadHalf<DuplexStream>>>) -> ClientRequest {
        let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        decode_line(&line).unwrap()
    }

    async fn call(server: &mut (impl AsyncWrite + Unpin), id: &str) {
        call_with(server, id, HostHelperCommand::Status).await;
    }

    async fn call_with(
        server: &mut (impl AsyncWrite + Unpin),
        id: &str,
        command: HostHelperCommand,
    ) {
        let call = ServerEvent::HostHelperCall {
            id: id.into(),
            machine: "laptop".into(),
            command,
        };
        let line = encode_line(&call).unwrap();
        server.write_all(line.as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn a_link_registers_then_answers_calls_until_the_server_refuses_it() {
        let (laptop, server) = tokio::io::duplex(64 * 1024);
        let (from_server, to_server) = tokio::io::split(laptop);
        let (from_laptop, mut to_laptop) = tokio::io::split(server);
        let calls = Arc::new(Semaphore::new(1));
        let helper = HostHelper::new_enabled();
        let home = std::env::temp_dir();
        let link = serve_link(from_server, to_server, "laptop", &home, &helper, &calls);

        let server = async {
            let mut lines = BufReader::new(from_laptop).lines();
            assert!(matches!(
                next_request(&mut lines).await,
                ClientRequest::Hello { .. }
            ));
            assert_eq!(
                next_request(&mut lines).await,
                ClientRequest::HostHelperRegister {
                    machine: "laptop".into(),
                    os: std::env::consts::OS.into(),
                    arch: std::env::consts::ARCH.into(),
                    daemon_version: build_version().into(),
                }
            );

            // An event from a newer daemon and a broken line must not end the link.
            to_laptop
                .write_all(b"{\"event\":\"from_the_future\"}\nnot json\n")
                .await
                .unwrap();
            for id in ["c1", "c2"] {
                call(&mut to_laptop, id).await;
                let ClientRequest::HostHelperReply {
                    id: replied,
                    ok,
                    data,
                    ..
                } = next_request(&mut lines).await
                else {
                    panic!("not a reply");
                };
                assert_eq!((replied.as_str(), ok), (id, true));
                assert_eq!(data.unwrap()["hostname"], "laptop");
            }

            let running = calls.clone().acquire_owned().await.unwrap();
            call(&mut to_laptop, "c3").await;
            let ClientRequest::HostHelperReply { ok, error, .. } = next_request(&mut lines).await
            else {
                panic!("not a reply");
            };
            assert!(!ok);
            assert!(error.unwrap().contains("busy"));
            drop(running);

            let refusal = ServerEvent::Error {
                code: "bad_request".into(),
                message: "unknown variant".into(),
            };
            let line = encode_line(&refusal).unwrap();
            to_laptop.write_all(line.as_bytes()).await.unwrap();
        };
        let (ended, ()) = tokio::join!(link, server);
        assert!(ended.unwrap_err().to_string().contains("bad_request"));
        assert_eq!(calls.available_permits(), 1);
    }

    #[tokio::test]
    async fn chats_can_be_reached_while_the_diagnostics_are_off() {
        let (laptop, server) = tokio::io::duplex(64 * 1024);
        let (from_server, to_server) = tokio::io::split(laptop);
        let (from_laptop, mut to_laptop) = tokio::io::split(server);
        let calls = Arc::new(Semaphore::new(1));
        let helper = HostHelper::new();
        // No daemon runs in this home.
        let home = std::env::temp_dir().join(format!("mb-no-home-{}", std::process::id()));
        let link = serve_link(from_server, to_server, "laptop", &home, &helper, &calls);

        let server = async {
            let mut lines = BufReader::new(from_laptop).lines();
            next_request(&mut lines).await;
            next_request(&mut lines).await;
            let message = HostHelperCommand::SessionsSend {
                from: "VPS Contabo:abc".into(),
                target: "chat".into(),
                text: "ping".into(),
                depth: 1,
            };
            for (command, sessions, refusal) in [
                (HostHelperCommand::SessionsList, Some(json!({"sessions": []})), ""),
                (message, None, "not open"),
                (HostHelperCommand::Status, None, "disabled"),
            ] {
                call_with(&mut to_laptop, "c1", command).await;
                let ClientRequest::HostHelperReply {
                    ok, data, error, ..
                } = next_request(&mut lines).await
                else {
                    panic!("not a reply");
                };
                assert_eq!((ok, data), (sessions.is_some(), sessions));
                assert!(error.unwrap_or_default().contains(refusal));
            }
            let refusal = ServerEvent::Error {
                code: "done".into(),
                message: String::new(),
            };
            let line = encode_line(&refusal).unwrap();
            to_laptop.write_all(line.as_bytes()).await.unwrap();
        };
        let (ended, ()) = tokio::join!(link, server);
        assert!(ended.unwrap_err().to_string().contains("done"));
    }
}
