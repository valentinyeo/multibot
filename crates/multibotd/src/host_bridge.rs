//! Lets agents on this server reach the laptops connected to its shared hub.
//!
//! A laptop's `multibotd --host-bridge` registers over its SSH connection. `multibotd host-helper`
//! asks the hub through `~/.multibot/host-helper.sock`, and the hub passes the call to the one
//! connection that registered the machine. Everything here is cold: a daemon without laptops only
//! holds an idle listener.
//!
//! `multibotd --bridge-stdio <machine>` uses the same socket to talk to a stdio daemon on that
//! laptop. Its connection becomes a stream: lines pass both ways unread until either side ends.

use crate::providers::now_ms;
use anyhow::{Context, Result, anyhow, bail, ensure};
use multibot_proto::{
    BridgeMachineInfo, ClientRequest, HostHelperCommand, MAX_HOST_HELPER_REPLY_BYTES, ServerEvent,
    SessionSummary, encode_line, normalize_machine_name,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

pub(crate) const SOCKET_NAME: &str = "host-helper.sock";

/// Room for a full clipboard, escaped as JSON.
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
/// Each call can bring back a reply of up to 1 MiB, and the hub has 10 MB for everything.
const MAX_CALLS: usize = 4;
/// More than `MAX_CALLS`, so a busy hub still lists machines and can say that it is busy.
const MAX_CALLERS: usize = 16;
const MAX_BRIDGE_STREAMS: usize = 16;
const MAX_BRIDGE_STREAMS_PER_MACHINE: usize = 8;
/// Longest line a client may send into a stream.
const MAX_STREAM_LINE_BYTES: usize = 4 * 1024 * 1024;
/// What a laptop may send ahead of a slow client. The hub can take in over a hundred short lines
/// before the client's task runs, and one history page alone can be more than a megabyte.
const MAX_STREAM_QUEUE_LINES: usize = 256;
const MAX_STREAM_QUEUE_BYTES: usize = 4 * 1024 * 1024;
/// How often a stream looks for room in the queue of a busy laptop.
const STREAM_RETRY: Duration = Duration::from_millis(10);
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
    /// Turns this connection into a stream, once the answer said ok.
    BridgeStream {
        machine: String,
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

/// A `BridgeStreamData` or `BridgeStreamClose` of a laptop.
#[derive(Deserialize)]
struct StreamFrame {
    op: String,
    channel_id: String,
    #[serde(default)]
    line: String,
}

struct Registration {
    client: u64,
    machine: BridgeMachineInfo,
    wire: mpsc::Sender<String>,
}

struct Pending {
    client: u64,
    machine: String,
    /// Takes the laptop's `HostHelperReply` line as it came.
    answer: oneshot::Sender<String>,
}

/// The laptop's end of a stream. Dropping it ends the stream, and the task that serves the client
/// then tells the laptop.
struct StreamEntry {
    client: u64,
    machine: String,
    tx: mpsc::Sender<(String, OwnedSemaphorePermit)>,
    /// Bytes `tx` still has room for. Each line holds its share until the client has it.
    room: Arc<Semaphore>,
    _open: oneshot::Sender<()>,
}

impl StreamEntry {
    /// Returns false when the client is gone or fell too far behind.
    fn push(&self, line: String) -> bool {
        let bytes = line.len().min(MAX_STREAM_QUEUE_BYTES) as u32;
        let Ok(room) = Arc::clone(&self.room).try_acquire_many_owned(bytes) else {
            return false;
        };
        self.tx.try_send((line, room)).is_ok()
    }
}

/// The client's end of a stream.
struct Stream {
    channel_id: String,
    lines: mpsc::Receiver<(String, OwnedSemaphorePermit)>,
    /// Completes when the `StreamEntry` is dropped.
    ended: oneshot::Receiver<()>,
    /// Weak, because the hub can only close a laptop's connection once nobody can write to it.
    wire: mpsc::WeakSender<String>,
}

#[derive(Default)]
struct State {
    /// In the order they arrived. A laptop that changed networks can still hold its old, dead
    /// connection, so one machine may be here twice and the newest entry is the one that counts.
    registrations: Vec<Registration>,
    pending: HashMap<String, Pending>,
    streams: HashMap<String, StreamEntry>,
    next_id: u64,
}

impl State {
    fn machines(&self) -> BTreeMap<&str, &Registration> {
        self.registrations
            .iter()
            .map(|registration| (registration.machine.machine.as_str(), registration))
            .collect()
    }

    fn machine_infos(&self) -> Vec<BridgeMachineInfo> {
        self.machines()
            .into_values()
            .map(|registration| registration.machine.clone())
            .collect()
    }

    /// Two hubs must not share ids, because a late reply can outlive the hub that asked.
    fn new_id(&mut self) -> String {
        self.next_id += 1;
        format!("{}-{}", std::process::id(), self.next_id)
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

    /// Drops `client`'s registrations, one machine or all of them. Dropping a pending call or a
    /// stream tells its caller that the machine left.
    fn remove(&mut self, client: u64, machine: Option<&str>) {
        let keep = |owner: u64, name: &str| {
            owner != client || machine.is_some_and(|machine| machine != name)
        };
        self.registrations
            .retain(|entry| keep(entry.client, &entry.machine.machine));
        self.pending
            .retain(|_, call| keep(call.client, &call.machine));
        self.streams
            .retain(|_, stream| keep(stream.client, &stream.machine));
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
    /// Adds or removes a machine of `client`. `wire` leads to that laptop. Returns the connected
    /// machines if that changed them.
    #[cold]
    #[inline(never)]
    pub(crate) fn handle(
        &self,
        client: u64,
        wire: &mpsc::Sender<String>,
        request: ClientRequest,
    ) -> Option<Vec<BridgeMachineInfo>> {
        self.change(|state| match request {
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
                    machine: BridgeMachineInfo {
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
        })
    }

    /// Runs `edit`, and returns the connected machines if it changed them.
    fn change(&self, edit: impl FnOnce(&mut State)) -> Option<Vec<BridgeMachineInfo>> {
        let mut state = self.state.lock().unwrap();
        let before = state.machine_infos();
        edit(&mut state);
        let after = state.machine_infos();
        (after != before).then_some(after)
    }

    /// The connected machines, sorted by name.
    pub(crate) fn machine_infos(&self) -> Vec<BridgeMachineInfo> {
        self.state.lock().unwrap().machine_infos()
    }

    /// Passes a laptop's reply or stream line to its caller, and hands back any other line. The
    /// reply stays the one string it arrived as, because a parsed screenshot would not fit the
    /// hub's 10 MB.
    pub(crate) fn take_reply(&self, client: u64, line: String) -> Option<String> {
        if !line.contains("host_helper_reply") && !line.contains("bridge_stream_") {
            return Some(line);
        }
        if self.pass_stream_frame(client, &line) {
            return None;
        }
        self.pass_reply(client, line)
    }

    /// Returns whether `line` was a stream message. One for a stream that just ended is dropped.
    #[cold]
    #[inline(never)]
    fn pass_stream_frame(&self, client: u64, line: &str) -> bool {
        let Ok(frame) = serde_json::from_str::<StreamFrame>(line) else {
            return false;
        };
        let closes = match frame.op.as_str() {
            "bridge_stream_data" => false,
            "bridge_stream_close" => true,
            _ => return false,
        };
        let mut state = self.state.lock().unwrap();
        let Some(stream) = state
            .streams
            .get(&frame.channel_id)
            .filter(|stream| stream.client == client)
        else {
            return true;
        };
        // A client that lost one line could not trust the rest, so a full queue ends the stream.
        if closes || !stream.push(frame.line) {
            state.streams.remove(&frame.channel_id);
        }
        true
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
    pub(crate) fn disconnect(&self, client: u64) -> Option<Vec<BridgeMachineInfo>> {
        self.change(|state| state.remove(client, None))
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
    fn spawn_answer(&self, stream: UnixStream, caller: OwnedSemaphorePermit) {
        let bridge = self.clone();
        tokio::spawn(async move {
            let _ = bridge.answer(stream, caller).await;
        });
    }

    async fn answer(&self, stream: UnixStream, caller: OwnedSemaphorePermit) -> Result<()> {
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let request = read_line(&mut reader, MAX_REQUEST_BYTES);
        let line = tokio::time::timeout(IO_TIMEOUT, request).await??;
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
            Ok(LocalRequest::BridgeStream { machine }) => match self.open_stream(&machine) {
                Ok(stream) => {
                    // A stream can last for days and has a limit of its own.
                    drop(caller);
                    Box::pin(self.relay(stream, reader, writer)).await;
                    return Ok(());
                }
                Err(message) => Err(message),
            },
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
        Ok(Answer {
            ok: true,
            data: Some(serde_json::to_value(self.machine_infos())?),
            error: None,
        })
    }

    fn open_stream(&self, wanted: &str) -> Result<Stream, String> {
        let mut state = self.state.lock().unwrap();
        let channel_id = state.new_id();
        let registration = state.resolve(Some(wanted))?;
        let client = registration.client;
        let machine = registration.machine.machine.clone();
        let wire = registration.wire.clone();
        let streams = &mut state.streams;
        let on_machine = streams.values().filter(|open| open.machine == machine);
        if streams.len() >= MAX_BRIDGE_STREAMS
            || on_machine.count() >= MAX_BRIDGE_STREAMS_PER_MACHINE
        {
            return Err(format!("Too many connections to {machine} are open"));
        }
        let line = encode_line(&ServerEvent::BridgeStreamOpen {
            channel_id: channel_id.clone(),
        })
        .map_err(|error| error.to_string())?;
        wire.try_send(line)
            .map_err(|_| format!("The connection to {machine} is stalled; retry shortly"))?;
        let (tx, lines) = mpsc::channel(MAX_STREAM_QUEUE_LINES);
        let (open, ended) = oneshot::channel();
        streams.insert(
            channel_id.clone(),
            StreamEntry {
                client,
                machine,
                tx,
                room: Arc::new(Semaphore::new(MAX_STREAM_QUEUE_BYTES)),
                _open: open,
            },
        );
        Ok(Stream {
            channel_id,
            lines,
            ended,
            wire: wire.downgrade(),
        })
    }

    /// Passes lines between a client and its laptop until either side ends, then tells the laptop.
    async fn relay(
        &self,
        stream: Stream,
        mut reader: BufReader<OwnedReadHalf>,
        mut writer: OwnedWriteHalf,
    ) {
        let Stream {
            channel_id,
            mut lines,
            ended,
            wire,
        } = stream;
        {
            let to_laptop = async {
                // Both the end of the input and a line over the limit are an error here.
                while let Ok(mut line) = read_line(&mut reader, MAX_STREAM_LINE_BYTES).await {
                    line.pop();
                    let event = ServerEvent::BridgeStreamData {
                        channel_id: channel_id.clone(),
                        line,
                    };
                    if !send_to_laptop(&wire, &event).await {
                        break;
                    }
                }
            };
            let to_client = async {
                if writer.write_all(b"{\"ok\":true}\n").await.is_err() {
                    return;
                }
                while let Some((mut line, _room)) = lines.recv().await {
                    line.push('\n');
                    if writer.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
            };
            tokio::pin!(to_client);
            tokio::select! {
                () = to_laptop => {}
                () = &mut to_client => {}
                // What the laptop sent before it left still belongs to the client, if it reads.
                _ = ended => { let _ = tokio::time::timeout(IO_TIMEOUT, to_client).await; }
            }
        }
        drop((reader, writer, lines));
        self.state.lock().unwrap().streams.remove(&channel_id);
        if let Some(wire) = wire.upgrade()
            && let Ok(line) = encode_line(&ServerEvent::BridgeStreamClose { channel_id })
        {
            let _ = wire.send(line).await;
        }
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
        let id = state.new_id();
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

/// Queues `event` for a laptop, or returns false when its connection ended.
///
/// The hub disconnects a laptop that has no room for one of the hub's own messages, so streams wait
/// while less than a quarter of the queue is free.
async fn send_to_laptop(wire: &mpsc::WeakSender<String>, event: &ServerEvent) -> bool {
    let Ok(line) = encode_line(event) else {
        return false;
    };
    loop {
        let Some(wire) = wire.upgrade() else {
            return false;
        };
        if wire.capacity() * 4 > wire.max_capacity() {
            return wire.try_send(line).is_ok();
        }
        drop(wire);
        tokio::time::sleep(STREAM_RETRY).await;
    }
}

async fn read_line(reader: &mut (impl AsyncBufRead + Unpin), limit: usize) -> Result<String> {
    let mut line = String::new();
    reader.take(limit as u64).read_line(&mut line).await?;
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

/// Connects this process's stdin and stdout to a stdio daemon on the laptop `machine`, until either
/// side ends.
///
/// Uses threads, because a tokio runtime waits for a stdin read that may never return.
pub(crate) fn bridge_stdio_cli(machine: &str) -> Result<()> {
    use std::io::{BufRead, BufReader, Write};

    let socket = socket_path(&dirs::home_dir().context("Home directory unavailable")?);
    // The hub starts with the first laptop, so no hub means no laptop.
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket) else {
        bail!(NO_MACHINE);
    };
    let request = LocalRequest::BridgeStream {
        machine: machine.to_owned(),
    };
    stream.set_read_timeout(Some(2 * IO_TIMEOUT))?;
    stream.write_all(encode_line(&request)?.as_bytes())?;
    let mut from_laptop = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    from_laptop
        .read_line(&mut line)
        .context("The Multibot hub did not answer")?;
    let answer: Answer = serde_json::from_str(&line)
        .context("The Multibot hub closed the connection; retry shortly")?;
    if !answer.ok {
        bail!(answer.error.unwrap_or_else(|| "The hub refused".into()));
    }
    stream.set_read_timeout(None)?;

    std::thread::Builder::new()
        .name("bridge-stdin".into())
        .spawn(move || {
            copy(std::io::stdin().lock(), &stream);
            // The hub answers with the end of its side, which ends this process.
            let _ = stream.shutdown(std::net::Shutdown::Write);
        })?;
    copy(from_laptop, std::io::stdout().lock());
    Ok(())
}

/// Copies what arrives at once, until the source ends or the target is gone.
fn copy(mut from: impl std::io::BufRead, mut to: impl std::io::Write) {
    while let Ok(bytes) = from.fill_buf() {
        let count = bytes.len();
        if count == 0 || to.write_all(bytes).and_then(|()| to.flush()).is_err() {
            break;
        }
        from.consume(count);
    }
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
            LocalRequest::Call { .. } | LocalRequest::BridgeStream { .. } => {
                Answer::error(NO_MACHINE)
            }
        });
    };
    let limit = match request {
        LocalRequest::Machines | LocalRequest::BridgeStream { .. } => Duration::ZERO,
        LocalRequest::Call { command, .. } => call_timeout(command),
    } + 3 * IO_TIMEOUT;
    let exchange = async {
        let (reader, mut writer) = stream.into_split();
        writer.write_all(line.as_bytes()).await?;
        read_line(&mut BufReader::new(reader), MAX_HOST_HELPER_REPLY_BYTES).await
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
    fn only_a_visible_change_of_the_machines_is_reported() {
        let bridge = HostBridge::default();
        let (wire, _laptop) = mpsc::channel(4);
        let register = |client, version: &str| {
            let request = ClientRequest::HostHelperRegister {
                machine: "laptop".into(),
                os: "windows".into(),
                arch: "x86_64".into(),
                daemon_version: version.into(),
            };
            bridge.handle(client, &wire, request)
        };
        let first = register(1, "0.1.8").unwrap();
        assert_eq!(first, bridge.machine_infos());
        assert_eq!(first[0].daemon_version, "0.1.8");
        assert_eq!(register(2, "0.1.9").unwrap()[0].daemon_version, "0.1.9");

        // The newer connection already replaced this one, and client 3 never had a machine.
        assert_eq!(bridge.disconnect(1), None);
        assert_eq!(bridge.disconnect(3), None);
        assert_eq!(bridge.disconnect(2), Some(Vec::new()));
    }

    fn stream_line(op: &str, channel_id: &str, line: &str) -> String {
        json!({"op": op, "channel_id": channel_id, "line": line}).to_string()
    }

    #[test]
    fn a_stream_takes_lines_only_from_its_own_laptop() {
        let bridge = HostBridge::default();
        let (_wire, mut laptop) = register(&bridge, 1, "laptop");
        let _other = register(&bridge, 2, "other");
        let mut stream = bridge.open_stream("lap").unwrap();
        let id = stream.channel_id.clone();
        assert_eq!(
            multibot_proto::decode_line::<ServerEvent>(&laptop.try_recv().unwrap()).unwrap(),
            ServerEvent::BridgeStreamOpen {
                channel_id: id.clone()
            }
        );

        for (client, op, text) in [
            (2, "bridge_stream_data", "stranger"),
            (2, "bridge_stream_close", ""),
            // A chat may quote the name of another laptop message.
            (1, "bridge_stream_data", "host_helper_reply"),
        ] {
            assert_eq!(bridge.take_reply(client, stream_line(op, &id, text)), None);
        }
        assert_eq!(stream.lines.try_recv().unwrap().0, "host_helper_reply");
        assert!(stream.lines.try_recv().is_err());

        // Text that only mentions the message is some other client's line.
        let prompt = json!({"op": "send_prompt", "text": "bridge_stream_data"}).to_string();
        assert_eq!(bridge.take_reply(1, prompt.clone()), Some(prompt));

        let close = json!({"op": "bridge_stream_close", "channel_id": id}).to_string();
        assert_eq!(bridge.take_reply(1, close), None);
        assert_eq!(
            stream.ended.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        assert!(bridge.state.lock().unwrap().streams.is_empty());
        // Lines that were on their way when the stream ended are not requests either.
        let late = stream_line("bridge_stream_data", &id, "late");
        assert_eq!(bridge.take_reply(1, late), None);
    }

    #[test]
    fn a_stream_survives_a_burst_but_not_a_client_that_stopped_reading() {
        let bridge = HostBridge::default();
        let _laptop = register(&bridge, 1, "laptop");
        let open = |bridge: &HostBridge| bridge.state.lock().unwrap().streams.len();

        let mut burst = bridge.open_stream("laptop").unwrap();
        for _ in 0..MAX_STREAM_QUEUE_LINES {
            bridge.take_reply(1, stream_line("bridge_stream_data", &burst.channel_id, "x"));
        }
        assert_eq!(open(&bridge), 1);
        bridge.take_reply(1, stream_line("bridge_stream_data", &burst.channel_id, "x"));
        assert_eq!(open(&bridge), 0);
        let mut kept = 0;
        while burst.lines.try_recv().is_ok() {
            kept += 1;
        }
        assert_eq!(kept, MAX_STREAM_QUEUE_LINES);

        // A line over the limit still fits into an empty queue, and nothing fits after it.
        let mut large = bridge.open_stream("laptop").unwrap();
        let page = "x".repeat(MAX_STREAM_QUEUE_BYTES + 1);
        let page = stream_line("bridge_stream_data", &large.channel_id, &page);
        bridge.take_reply(1, page.clone());
        drop(large.lines.try_recv().unwrap());
        bridge.take_reply(1, page);
        assert_eq!(open(&bridge), 1);
        bridge.take_reply(1, stream_line("bridge_stream_data", &large.channel_id, "x"));
        assert_eq!(open(&bridge), 0);
    }

    #[test]
    fn open_streams_are_limited_and_leave_with_their_laptop() {
        let bridge = HostBridge::default();
        assert_eq!(bridge.open_stream("laptop").err(), Some(NO_MACHINE.into()));
        let mut laptops = Vec::new();
        let mut streams = Vec::new();
        for (client, machine) in [(1, "a"), (2, "b"), (3, "c")] {
            let (wire, laptop) = mpsc::channel(64);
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
            laptops.push((wire, laptop));
        }
        for machine in ["a", "b"] {
            for _ in 0..MAX_BRIDGE_STREAMS_PER_MACHINE {
                streams.push(bridge.open_stream(machine).unwrap());
            }
            let error = bridge.open_stream(machine).err().unwrap();
            assert!(error.contains("Too many"), "{error}");
        }
        assert_eq!(streams.len(), MAX_BRIDGE_STREAMS);
        assert!(bridge.open_stream("c").is_err());

        bridge.disconnect(1);
        assert!(bridge.open_stream("c").is_ok());
        for (index, stream) in streams.iter_mut().enumerate() {
            let ended = stream.ended.try_recv() == Err(oneshot::error::TryRecvError::Closed);
            assert_eq!(ended, index < MAX_BRIDGE_STREAMS_PER_MACHINE);
        }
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
