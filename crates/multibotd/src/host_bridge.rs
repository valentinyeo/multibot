//! Lets agents on this server reach the laptops connected to its shared hub.
//!
//! A laptop's `multibotd --host-bridge` registers over its SSH connection. `multibotd host-helper`
//! asks the hub through `~/.multibot/host-helper.sock`, and the hub passes the call to the one
//! connection that registered the machine. Everything here is cold: a daemon without laptops only
//! holds an idle listener.

use crate::providers::now_ms;
use anyhow::{Context, Result, anyhow, bail, ensure};
use multibot_proto::{
    ClientRequest, HostHelperCommand, MAX_HOST_HELPER_REPLY_BYTES, ServerEvent, SessionSummary,
    encode_line, normalize_machine_name,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, mpsc, oneshot};

pub(crate) const SOCKET_NAME: &str = "host-helper.sock";

/// Room for a full clipboard, escaped as JSON.
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
/// Each call can bring back a reply of up to 1 MiB, and the hub has 10 MB for everything.
const MAX_CALLS: usize = 4;
/// More than `MAX_CALLS`, so a busy hub still lists machines and can say that it is busy.
const MAX_CALLERS: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const CALL_TIMEOUT_SECS: u64 = 35;
/// A laptop that sleeps, or is too old to know the command, never answers. `sessions list` waits
/// for it no longer than this.
const SESSIONS_LIST_TIMEOUT_SECS: u64 = 3;
const SESSIONS_SEND_TIMEOUT_SECS: u64 = 15;
const DEFAULT_SHELL_TIMEOUT_SECS: u64 = 30;
const MAX_SHELL_TIMEOUT_SECS: u64 = 120;
/// What a call may take on top of its shell command: the network and starting PowerShell.
const SHELL_MARGIN_SECS: u64 = 10;
const NO_MACHINE: &str =
    "No laptop is connected to this server. Start Multi Bot on the laptop, then retry";

const HELP: &str = "\
multibotd host-helper <command>

  machines [--plain]                              Laptops connected to this server
  status
  shell [--timeout <seconds>] <command>           Runs PowerShell on the laptop
  ps [--sort memory|cpu|name] [--limit N] [--name <filter>]
  read [--tail N] [--grep <text>] <path>
  ls <path>
  clip [--set <text>]
  screenshot
  notify [--title <title>] <message>
  exec <json>                                     Any host helper command, such as '{\"cmd\":\"status\"}'

Every command but machines takes --machine <name>, a full name or a prefix only one machine has. It
may be left out while one machine is connected. The answer is JSON with ok, data and error, and the
exit code is 1 when ok is false. Text that starts with -- goes after a lone --.";

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum LocalRequest {
    Machines,
    Call {
        machine: Option<String>,
        command: HostHelperCommand,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Answer {
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
}

impl Answer {
    fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

/// The parts of a `HostHelperReply` the hub needs. Serde skips the rest without copying it.
#[derive(Deserialize)]
struct ReplyHead {
    op: String,
    id: String,
}

#[derive(Serialize)]
struct Machine {
    machine: String,
    os: String,
    arch: String,
    daemon_version: String,
    connected_at_ms: i64,
}

struct Registration {
    client: u64,
    machine: Machine,
    wire: mpsc::Sender<String>,
}

struct Pending {
    client: u64,
    machine: String,
    /// Takes the laptop's `HostHelperReply` line as it came.
    answer: oneshot::Sender<String>,
}

#[derive(Default)]
struct State {
    /// In the order they arrived. A laptop that changed networks can still hold its old, dead
    /// connection, so one machine may be here twice and the newest entry is the one that counts.
    registrations: Vec<Registration>,
    pending: HashMap<String, Pending>,
    next_id: u64,
}

impl State {
    fn machines(&self) -> BTreeMap<&str, &Registration> {
        self.registrations
            .iter()
            .map(|registration| (registration.machine.machine.as_str(), registration))
            .collect()
    }

    /// Finds the machine `wanted` names, or the only one there is.
    fn resolve(&self, wanted: Option<&str>) -> Result<&Registration, String> {
        let machines = self.machines();
        if machines.is_empty() {
            return Err(NO_MACHINE.into());
        }
        let connected = || machines.keys().copied().collect::<Vec<_>>().join(", ");
        let wanted = wanted.map(normalize_machine_name);
        if let Some(exact) = wanted.as_deref().and_then(|wanted| machines.get(wanted)) {
            return Ok(exact);
        }
        let mut matching = machines.iter().filter(|(name, _)| {
            wanted
                .as_deref()
                .is_none_or(|wanted| name.starts_with(wanted))
        });
        match (matching.next(), matching.next()) {
            (Some((_, only)), None) => Ok(only),
            (None, _) => Err(format!(
                "No connected machine is called {}. Connected: {}",
                wanted.unwrap_or_default(),
                connected()
            )),
            (Some(_), Some(_)) => Err(format!(
                "Several machines match, choose one with --machine <name>. Connected: {}",
                connected()
            )),
        }
    }

    /// Drops `client`'s registrations, one machine or all of them. Dropping a pending call tells
    /// its caller that the machine left.
    fn remove(&mut self, client: u64, machine: Option<&str>) {
        let keep = |owner: u64, name: &str| {
            owner != client || machine.is_some_and(|machine| machine != name)
        };
        self.registrations
            .retain(|entry| keep(entry.client, &entry.machine.machine));
        self.pending
            .retain(|_, call| keep(call.client, &call.machine));
    }
}

#[derive(Clone, Default)]
pub(crate) struct HostBridge {
    state: Arc<Mutex<State>>,
    /// Held from asking for a screenshot until its caller has it. Screenshots are the replies that
    /// come close to the size limit, so the hub carries one at a time.
    screenshot: Arc<tokio::sync::Mutex<()>>,
}

impl HostBridge {
    /// Adds or removes a machine of `client`. `wire` leads to that laptop.
    #[cold]
    #[inline(never)]
    pub(crate) fn handle(&self, client: u64, wire: &mpsc::Sender<String>, request: ClientRequest) {
        let mut state = self.state.lock().unwrap();
        match request {
            ClientRequest::HostHelperRegister {
                machine,
                os,
                arch,
                daemon_version,
            } => {
                let machine = normalize_machine_name(&machine);
                if machine.is_empty() {
                    return;
                }
                state.remove(client, Some(&machine));
                state.registrations.push(Registration {
                    client,
                    machine: Machine {
                        machine,
                        os,
                        arch,
                        daemon_version,
                        connected_at_ms: now_ms(),
                    },
                    wire: wire.clone(),
                });
            }
            ClientRequest::HostHelperUnregister { machine } => {
                state.remove(client, Some(&normalize_machine_name(&machine)));
            }
            _ => {}
        }
    }

    /// Passes a laptop's reply to its caller, and hands back any other line. The reply stays the
    /// one string it arrived as, because a parsed screenshot would not fit the hub's 10 MB.
    pub(crate) fn take_reply(&self, client: u64, line: String) -> Option<String> {
        if !line.contains("host_helper_reply") {
            return Some(line);
        }
        self.pass_reply(client, line)
    }

    #[cold]
    #[inline(never)]
    fn pass_reply(&self, client: u64, line: String) -> Option<String> {
        let id = match serde_json::from_str::<ReplyHead>(&line) {
            Ok(head) if head.op == "host_helper_reply" => head.id,
            _ => return Some(line),
        };
        let mut state = self.state.lock().unwrap();
        if state
            .pending
            .get(&id)
            .is_some_and(|call| call.client == client)
            && let Some(call) = state.pending.remove(&id)
        {
            let _ = call.answer.send(line);
        }
        None
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn disconnect(&self, client: u64) {
        self.state.lock().unwrap().remove(client, None);
    }

    /// Lets go of every connection, so the hub can close them.
    #[cold]
    #[inline(never)]
    pub(crate) fn clear(&self) {
        *self.state.lock().unwrap() = State::default();
    }

    /// Answers `multibotd host-helper` callers until the runtime ends.
    pub(crate) fn serve(&self, listener: UnixListener) {
        let bridge = self.clone();
        tokio::spawn(async move {
            // Bounds idle callers too, which would otherwise grow the daemon.
            let callers = Arc::new(Semaphore::new(MAX_CALLERS));
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(caller) = callers.clone().try_acquire_owned() else {
                    continue;
                };
                bridge.spawn_answer(stream, caller);
            }
        });
    }

    #[cold]
    #[inline(never)]
    fn spawn_answer(&self, stream: UnixStream, caller: tokio::sync::OwnedSemaphorePermit) {
        let bridge = self.clone();
        tokio::spawn(async move {
            let _caller = caller;
            let _ = bridge.answer(stream).await;
        });
    }

    async fn answer(&self, stream: UnixStream) -> Result<()> {
        let (reader, mut writer) = stream.into_split();
        let line = tokio::time::timeout(IO_TIMEOUT, read_line(reader, MAX_REQUEST_BYTES)).await??;
        // Declared before the answer, so the next screenshot starts once this one left memory.
        let mut turn = None;
        let answer = match serde_json::from_str(&line) {
            Ok(LocalRequest::Machines) => Ok(serde_json::to_string(&self.machines()?)?),
            Ok(LocalRequest::Call { machine, command }) => {
                let screenshot = command == HostHelperCommand::Screenshot;
                if screenshot {
                    let wait = tokio::time::timeout(IO_TIMEOUT, self.screenshot.lock());
                    turn = wait.await.ok();
                }
                if screenshot && turn.is_none() {
                    Err("Another screenshot is still on its way; retry shortly".into())
                } else {
                    let limit = call_timeout(&command);
                    self.call(machine.as_deref(), command, limit).await
                }
            }
            Err(error) => Err(format!("Unreadable request: {error}")),
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(message) => serde_json::to_string(&Answer::error(message))?,
        };
        let write = async {
            writer.write_all(answer.as_bytes()).await?;
            writer.write_all(b"\n").await
        };
        tokio::time::timeout(IO_TIMEOUT, write).await??;
        Ok(())
    }

    fn machines(&self) -> Result<Answer> {
        let state = self.state.lock().unwrap();
        let machines: Vec<_> = state
            .machines()
            .into_values()
            .map(|registration| &registration.machine)
            .collect();
        Ok(Answer {
            ok: true,
            data: Some(serde_json::to_value(machines)?),
            error: None,
        })
    }

    /// Returns the laptop's reply line, which reads as an `Answer` with two extra fields.
    async fn call(
        &self,
        wanted: Option<&str>,
        command: HostHelperCommand,
        limit: Duration,
    ) -> Result<String, String> {
        let (id, machine, answer) = self.send_call(wanted, command)?;
        let outcome = tokio::time::timeout(limit, answer).await;
        self.state.lock().unwrap().pending.remove(&id);
        match outcome {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) => Err(format!("{machine} disconnected before it answered")),
            Err(_) => Err(format!(
                "{machine} did not answer within {} seconds",
                limit.as_secs()
            )),
        }
    }

    fn send_call(
        &self,
        wanted: Option<&str>,
        command: HostHelperCommand,
    ) -> Result<(String, String, oneshot::Receiver<String>), String> {
        let mut state = self.state.lock().unwrap();
        // The answer to a message is one short line, so a busy hub still passes messages on.
        let limit = match command {
            HostHelperCommand::SessionsSend { .. } => MAX_CALLERS,
            _ => MAX_CALLS,
        };
        if state.pending.len() >= limit {
            return Err("The host helper is busy; retry shortly".into());
        }
        // Two hubs must not share ids, because a late reply can outlive the hub that asked.
        let id = format!("{}-{}", std::process::id(), state.next_id);
        let registration = state.resolve(wanted)?;
        let client = registration.client;
        let machine = registration.machine.machine.clone();
        let line = encode_line(&ServerEvent::HostHelperCall {
            id: id.clone(),
            machine: machine.clone(),
            command,
        })
        .map_err(|error| error.to_string())?;
        registration
            .wire
            .try_send(line)
            .map_err(|_| format!("The connection to {machine} is stalled; retry shortly"))?;
        let (sender, answer) = oneshot::channel();
        state.next_id += 1;
        state.pending.insert(
            id.clone(),
            Pending {
                client,
                machine: machine.clone(),
                answer: sender,
            },
        );
        Ok((id, machine, answer))
    }
}

fn call_timeout(command: &HostHelperCommand) -> Duration {
    let secs = match command {
        HostHelperCommand::Shell { timeout_secs, .. } => {
            let shell = timeout_secs
                .unwrap_or(DEFAULT_SHELL_TIMEOUT_SECS)
                .min(MAX_SHELL_TIMEOUT_SECS);
            CALL_TIMEOUT_SECS.max(shell + SHELL_MARGIN_SECS)
        }
        HostHelperCommand::SessionsList => SESSIONS_LIST_TIMEOUT_SECS,
        HostHelperCommand::SessionsSend { .. } => SESSIONS_SEND_TIMEOUT_SECS,
        _ => CALL_TIMEOUT_SECS,
    };
    Duration::from_secs(secs)
}

async fn read_line(reader: impl tokio::io::AsyncRead + Unpin, limit: usize) -> Result<String> {
    let mut line = String::new();
    BufReader::new(reader.take(limit as u64))
        .read_line(&mut line)
        .await?;
    ensure!(
        line.ends_with('\n'),
        "The message is larger than {limit} bytes or was cut off"
    );
    Ok(line)
}

pub(crate) fn cli(args: &[String]) -> Result<()> {
    if args.is_empty() || args == ["--help"] {
        println!("{HELP}");
        return Ok(());
    }
    let (request, plain) = parse(args)?;
    let socket = socket_path(&dirs::home_dir().context("Home directory unavailable")?);
    let answer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(ask(&socket, &request))?;
    if request == LocalRequest::Machines {
        let machines = answer.data.unwrap_or_default();
        if plain {
            for machine in machines.as_array().into_iter().flatten() {
                println!("{}", machine["machine"].as_str().unwrap_or_default());
            }
        } else {
            println!("{machines}");
        }
        return Ok(());
    }
    println!("{}", serde_json::to_string(&answer)?);
    if !answer.ok {
        bail!(answer.error.unwrap_or_else(|| "The command failed".into()));
    }
    Ok(())
}

fn socket_path(home: &Path) -> PathBuf {
    home.join(".multibot").join(SOCKET_NAME)
}

/// The names of the laptops connected to this server, or none when the hub does not answer.
pub(crate) async fn list_connected_machines(home: &Path) -> Vec<String> {
    let socket = socket_path(home);
    let limit = Duration::from_secs(SESSIONS_LIST_TIMEOUT_SECS);
    let answer = tokio::time::timeout(limit, ask(&socket, &LocalRequest::Machines)).await;
    let Ok(Ok(Answer {
        data: Some(Value::Array(machines)),
        ..
    })) = answer
    else {
        return Vec::new();
    };
    machines
        .iter()
        .filter_map(|machine| machine["machine"].as_str())
        .map(str::to_owned)
        .collect()
}

/// The chats on every connected laptop, asked in parallel. A laptop that does not answer in time
/// is left out.
pub(crate) async fn list_bridge_sessions(home: &Path) -> Vec<(String, SessionSummary)> {
    #[derive(Deserialize)]
    struct Listing {
        sessions: Vec<SessionSummary>,
    }
    let mut tasks = tokio::task::JoinSet::new();
    for machine in list_connected_machines(home).await {
        let socket = socket_path(home);
        tasks.spawn(async move {
            let request = LocalRequest::Call {
                machine: Some(machine.clone()),
                command: HostHelperCommand::SessionsList,
            };
            // The hub gives up first, unless it hangs itself.
            let limit = Duration::from_secs(SESSIONS_LIST_TIMEOUT_SECS + 1);
            let answer = tokio::time::timeout(limit, ask(&socket, &request)).await;
            (machine, answer)
        });
    }
    let mut found = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let Ok((machine, Ok(Ok(answer)))) = joined else {
            continue;
        };
        let Ok(listing) = serde_json::from_value::<Listing>(answer.data.unwrap_or_default()) else {
            continue;
        };
        found.extend(
            listing
                .sessions
                .into_iter()
                .map(|session| (machine.clone(), session)),
        );
    }
    found
}

/// Delivers one message to the chat `target` on the laptop `machine`.
pub(crate) async fn send_bridge_session(
    home: &Path,
    machine: &str,
    from: &str,
    target: &str,
    text: &str,
    depth: u8,
) -> Result<String> {
    let request = LocalRequest::Call {
        machine: Some(machine.to_owned()),
        command: HostHelperCommand::SessionsSend {
            from: from.to_owned(),
            target: target.to_owned(),
            text: text.to_owned(),
            depth,
        },
    };
    let answer = ask(&socket_path(home), &request).await?;
    ensure!(
        answer.ok,
        "Laptop '{machine}' did not take the message: {}",
        answer.error.unwrap_or_else(|| "no reason given".into())
    );
    let detail = answer
        .data
        .as_ref()
        .and_then(|data| data["detail"].as_str())
        .unwrap_or("Delivered");
    Ok(detail.to_owned())
}

async fn ask(socket: &Path, request: &LocalRequest) -> Result<Answer> {
    let line = encode_line(request)?;
    ensure!(
        line.len() <= MAX_REQUEST_BYTES,
        "The command is larger than {MAX_REQUEST_BYTES} bytes"
    );
    // The hub starts with the first laptop, so no hub means no laptop.
    let Ok(stream) = UnixStream::connect(socket).await else {
        return Ok(match request {
            LocalRequest::Machines => Answer {
                ok: true,
                data: Some(Value::Array(Vec::new())),
                error: None,
            },
            LocalRequest::Call { .. } => Answer::error(NO_MACHINE),
        });
    };
    let limit = match request {
        LocalRequest::Machines => Duration::ZERO,
        LocalRequest::Call { command, .. } => call_timeout(command),
    } + 3 * IO_TIMEOUT;
    let exchange = async {
        let (reader, mut writer) = stream.into_split();
        writer.write_all(line.as_bytes()).await?;
        read_line(reader, MAX_HOST_HELPER_REPLY_BYTES).await
    };
    let line = tokio::time::timeout(limit, exchange)
        .await
        .context("The Multibot hub did not answer")?
        .context("The Multibot hub closed the connection; retry shortly")?;
    Ok(serde_json::from_str(&line)?)
}

/// Returns the request and whether `machines` should print bare names.
fn parse(args: &[String]) -> Result<(LocalRequest, bool)> {
    const VALUE_FLAGS: [&str; 9] = [
        "--machine",
        "--timeout",
        "--sort",
        "--limit",
        "--name",
        "--tail",
        "--grep",
        "--set",
        "--title",
    ];
    let mut flags = BTreeMap::new();
    let mut words = Vec::new();
    let mut rest = args.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        if arg == "--" {
            words.extend(rest.by_ref());
        } else if arg == "--plain" {
            flags.insert(arg, "");
        } else if VALUE_FLAGS.contains(&arg) {
            let value = rest
                .next()
                .with_context(|| format!("{arg} needs a value"))?;
            flags.insert(arg, value);
        } else {
            ensure!(
                !arg.starts_with("--"),
                "Unknown option {arg}. Put text that starts with -- after a lone --"
            );
            words.push(arg);
        }
    }

    let mut words = words.into_iter();
    let name = words
        .next()
        .context("Missing command; run multibotd host-helper --help")?;
    let mut flag = |name: &str| flags.remove(name).map(str::to_owned);
    let mut word = |what: &str| {
        words
            .next()
            .map(str::to_owned)
            .with_context(|| format!("Missing {what}"))
    };
    let command = match name {
        "machines" => None,
        "status" => Some(HostHelperCommand::Status),
        "exec" => Some(serde_json::from_str(&word("command JSON")?).context("Bad command JSON")?),
        "shell" => Some(HostHelperCommand::Shell {
            command: word("PowerShell command")?,
            timeout_secs: number(flag("--timeout"))?,
        }),
        "ps" => Some(HostHelperCommand::Ps {
            sort: flag("--sort"),
            limit: number(flag("--limit"))?,
            name: flag("--name"),
        }),
        "read" => Some(HostHelperCommand::Read {
            path: word("path")?,
            tail: number(flag("--tail"))?,
            grep: flag("--grep"),
        }),
        "ls" => Some(HostHelperCommand::Ls {
            path: word("path")?,
        }),
        "clip" => Some(HostHelperCommand::Clip { set: flag("--set") }),
        "screenshot" => Some(HostHelperCommand::Screenshot),
        "notify" => Some(HostHelperCommand::Notify {
            message: word("message")?,
            title: flag("--title"),
        }),
        _ => bail!("Unknown command {name}; run multibotd host-helper --help"),
    };
    let (request, plain) = match command {
        None => (LocalRequest::Machines, flag("--plain").is_some()),
        Some(command) => (
            LocalRequest::Call {
                machine: flag("--machine"),
                command,
            },
            false,
        ),
    };
    if let Some(extra) = words.next() {
        bail!("Unexpected {extra}; quote text that has spaces");
    }
    if let Some(unused) = flags.keys().next() {
        bail!("{unused} does not apply to {name}");
    }
    Ok((request, plain))
}

fn number<T: FromStr>(value: Option<String>) -> Result<Option<T>> {
    value
        .map(|value| {
            value
                .parse()
                .map_err(|_| anyhow!("{value} is not a whole number"))
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LONG: Duration = Duration::from_secs(10);

    fn register(
        bridge: &HostBridge,
        client: u64,
        machine: &str,
    ) -> (mpsc::Sender<String>, mpsc::Receiver<String>) {
        let (wire, laptop) = mpsc::channel(4);
        bridge.handle(
            client,
            &wire,
            ClientRequest::HostHelperRegister {
                machine: machine.into(),
                os: "windows".into(),
                arch: "x86_64".into(),
                daemon_version: "0.1.9".into(),
            },
        );
        (wire, laptop)
    }

    fn names(bridge: &HostBridge) -> Vec<String> {
        let machines = bridge.machines().unwrap().data.unwrap();
        machines
            .as_array()
            .unwrap()
            .iter()
            .map(|machine| machine["machine"].as_str().unwrap().to_owned())
            .collect()
    }

    fn resolved(bridge: &HostBridge, wanted: Option<&str>) -> Result<u64, String> {
        let state = bridge.state.lock().unwrap();
        state.resolve(wanted).map(|registration| registration.client)
    }

    async fn call_id(laptop: &mut mpsc::Receiver<String>) -> String {
        let line = laptop.recv().await.unwrap();
        match multibot_proto::decode_line(&line).unwrap() {
            ServerEvent::HostHelperCall { id, .. } => id,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn reply(id: &str) -> String {
        json!({"op": "host_helper_reply", "id": id, "ok": true, "data": {"pid": 7}}).to_string()
    }

    #[test]
    fn a_machine_is_found_by_name_by_prefix_or_by_being_the_only_one() {
        let bridge = HostBridge::default();
        assert_eq!(resolved(&bridge, None), Err(NO_MACHINE.into()));

        let _first = register(&bridge, 1, " VALP1GEN7 ");
        assert_eq!(resolved(&bridge, None), Ok(1));

        let _second = register(&bridge, 2, "valx13s");
        assert_eq!(names(&bridge), ["valp1gen7", "valx13s"]);
        assert_eq!(resolved(&bridge, Some("ValX13s")), Ok(2));
        assert_eq!(resolved(&bridge, Some("valp")), Ok(1));
        for ambiguous in [None, Some("val")] {
            let error = resolved(&bridge, ambiguous).unwrap_err();
            assert!(error.contains("--machine"), "{error}");
            assert!(error.contains("valp1gen7, valx13s"), "{error}");
        }
        let error = resolved(&bridge, Some("other")).unwrap_err();
        assert!(error.contains("other"), "{error}");
        assert!(error.contains("valp1gen7, valx13s"), "{error}");

        // A full name wins over the longer names it is a prefix of.
        let _third = register(&bridge, 3, "valx13s-old");
        assert_eq!(resolved(&bridge, Some("valx13s")), Ok(2));
    }

    #[test]
    fn the_newest_connection_of_a_machine_counts_and_an_old_one_cannot_remove_it() {
        let bridge = HostBridge::default();
        let _old = register(&bridge, 1, "laptop");
        let (wire, _new) = register(&bridge, 2, "laptop");
        assert_eq!(names(&bridge), ["laptop"]);
        assert_eq!(resolved(&bridge, None), Ok(2));

        bridge.disconnect(1);
        assert_eq!(resolved(&bridge, None), Ok(2));

        let unregister = ClientRequest::HostHelperUnregister {
            machine: "LAPTOP".into(),
        };
        bridge.handle(1, &wire, unregister.clone());
        assert_eq!(names(&bridge), ["laptop"]);
        bridge.handle(2, &wire, unregister);
        assert!(names(&bridge).is_empty());
    }

    #[tokio::test]
    async fn only_the_asked_connection_can_answer() {
        let bridge = HostBridge::default();
        let (_wire, mut laptop) = register(&bridge, 1, "laptop");
        let (_, mut other) = register(&bridge, 2, "other");
        let call = bridge.call(Some("laptop"), HostHelperCommand::Status, LONG);
        let answer = async {
            let id = call_id(&mut laptop).await;
            assert_eq!(bridge.take_reply(2, reply(&id)), None);
            assert_eq!(bridge.state.lock().unwrap().pending.len(), 1);
            assert_eq!(bridge.take_reply(1, reply(&id)), None);
        };
        let (answer, ()) = tokio::join!(call, answer);
        assert_eq!(
            serde_json::from_str::<Answer>(&answer.unwrap()).unwrap(),
            Answer {
                ok: true,
                data: Some(json!({"pid": 7})),
                error: None,
            }
        );
        // Text that only mentions the message is some other client's line.
        let prompt = json!({"op": "send_prompt", "text": "host_helper_reply"}).to_string();
        assert_eq!(bridge.take_reply(1, prompt.clone()), Some(prompt));
        assert!(other.try_recv().is_err());
        assert!(bridge.state.lock().unwrap().pending.is_empty());
    }

    #[tokio::test]
    async fn a_silent_or_departed_machine_ends_the_call() {
        let bridge = HostBridge::default();
        let (_wire, mut laptop) = register(&bridge, 1, "laptop");
        let silent = bridge
            .call(None, HostHelperCommand::Status, Duration::from_millis(20))
            .await;
        assert!(silent.unwrap_err().contains("did not answer"));
        assert!(bridge.state.lock().unwrap().pending.is_empty());
        call_id(&mut laptop).await;

        let call = bridge.call(None, HostHelperCommand::Status, LONG);
        let leave = async {
            call_id(&mut laptop).await;
            bridge.disconnect(1);
        };
        let (departed, ()) = tokio::join!(call, leave);
        assert!(departed.unwrap_err().contains("disconnected"));
    }

    #[test]
    fn a_shell_call_outlasts_the_command_it_runs() {
        let shell = |timeout_secs| {
            call_timeout(&HostHelperCommand::Shell {
                command: "x".into(),
                timeout_secs,
            })
            .as_secs()
        };
        assert_eq!(call_timeout(&HostHelperCommand::Screenshot).as_secs(), 35);
        assert_eq!(call_timeout(&HostHelperCommand::SessionsList).as_secs(), 3);
        assert_eq!(shell(None), 40);
        assert_eq!(shell(Some(1)), 35);
        assert_eq!(shell(Some(60)), 70);
        assert_eq!(shell(Some(u64::MAX)), 130);
    }

    #[test]
    fn arguments_become_requests() {
        let parse = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            super::parse(&args)
        };
        let call = |machine: Option<&str>, command| {
            let machine = machine.map(str::to_owned);
            (LocalRequest::Call { machine, command }, false)
        };
        assert_eq!(parse(&["machines"]).unwrap(), (LocalRequest::Machines, false));
        assert_eq!(
            parse(&["machines", "--plain"]).unwrap(),
            (LocalRequest::Machines, true)
        );
        assert_eq!(
            parse(&["shell", "--machine", "p1", "Get-Date", "--timeout", "5"]).unwrap(),
            call(
                Some("p1"),
                HostHelperCommand::Shell {
                    command: "Get-Date".into(),
                    timeout_secs: Some(5),
                }
            )
        );
        assert_eq!(
            parse(&["--machine", "p1", "exec", r#"{"cmd":"clip","set":"x"}"#]).unwrap(),
            call(
                Some("p1"),
                HostHelperCommand::Clip {
                    set: Some("x".into()),
                }
            )
        );
        assert_eq!(
            parse(&["notify", "--title", "Build", "--", "--done"]).unwrap(),
            call(
                None,
                HostHelperCommand::Notify {
                    message: "--done".into(),
                    title: Some("Build".into()),
                }
            )
        );
        assert_eq!(
            parse(&["read", "a.log", "--tail", "3", "--grep", "error"]).unwrap(),
            call(
                None,
                HostHelperCommand::Read {
                    path: "a.log".into(),
                    tail: Some(3),
                    grep: Some("error".into()),
                }
            )
        );
        for bad in [
            &["--machine", "p1"][..],
            &["reboot"],
            &["shell"],
            &["shell", "Get-Date", "extra"],
            &["shell", "x", "--timeout", "soon"],
            &["ls", "C:\\", "--tail", "3"],
            &["machines", "--machine", "p1"],
            &["status", "--machine"],
            &["status", "--plain"],
            &["notify", "--done"],
            &["exec", "{}"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
