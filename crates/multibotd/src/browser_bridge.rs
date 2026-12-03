use crate::computer_browser::{CdpDiscovery, ComputerBrowser};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use multibot_proto::{
    BrowserCommand, BrowserResponse, ClientRequest, MAX_BROWSER_RESULT_BYTES, ServerEvent,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot},
};

const MAX_REQUEST_BYTES: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum LocalRequest {
    Probe {
        session_id: String,
    },
    Execute {
        session_id: String,
        command: BrowserCommand,
    },
}

struct Pending {
    session_id: String,
    binding_id: String,
    tx: oneshot::Sender<BrowserResponse>,
}

#[derive(Default)]
struct State {
    bindings: HashMap<String, HashSet<String>>,
    pending: HashMap<u64, Pending>,
    next_id: u64,
}

#[derive(Clone, Default)]
pub(crate) struct BrowserBridge(Arc<Mutex<State>>);

pub(crate) struct SocketGuard(PathBuf);
impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn error(message: impl Into<String>) -> BrowserResponse {
    BrowserResponse::Error {
        message: message.into(),
    }
}

impl BrowserBridge {
    pub(crate) fn handle(&self, request: ClientRequest) {
        let mut state = self.0.lock().unwrap();
        match request {
            ClientRequest::BrowserBind {
                session_id,
                binding_id,
            } => {
                state
                    .bindings
                    .entry(session_id)
                    .or_default()
                    .insert(binding_id);
            }
            ClientRequest::BrowserUnbind {
                session_id,
                binding_id,
            } => {
                if let Some(bindings) = state.bindings.get_mut(&session_id) {
                    bindings.remove(&binding_id);
                    if bindings.is_empty() {
                        state.bindings.remove(&session_id);
                    }
                }
                let ids: Vec<_> = state
                    .pending
                    .iter()
                    .filter(|(_, p)| p.session_id == session_id && p.binding_id == binding_id)
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    if let Some(pending) = state.pending.remove(&id) {
                        let _ = pending.tx.send(error("Browser pane closed"));
                    }
                }
            }
            ClientRequest::BrowserResult {
                request_id,
                binding_id,
                response,
            } => {
                if state
                    .pending
                    .get(&request_id)
                    .is_some_and(|p| p.binding_id == binding_id)
                    && let Some(pending) = state.pending.remove(&request_id)
                {
                    let response = match serde_json::to_vec(&response) {
                        Ok(data) if data.len() <= MAX_BROWSER_RESULT_BYTES => response,
                        _ => error("Browser response exceeds 2 MiB"),
                    };
                    let _ = pending.tx.send(response);
                }
            }
            _ => unreachable!(),
        }
    }

    pub(crate) fn listen(
        &self,
        home: &Path,
        out: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<SocketGuard> {
        let root = socket_root(home);
        for directory in [home.join(".multibot"), root.clone()] {
            match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure!(
                        std::fs::symlink_metadata(&directory)?.is_dir(),
                        "Browser socket directory is redirected"
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        prune_dead_sockets(&root);
        let _ = install_browser_shim(home);
        let _ = install_browser_skill(home);
        let path = root.join(format!("{}.sock", std::process::id()));
        let listener =
            UnixListener::bind(&path).context("Could not bind browser control socket")?;
        let guard = SocketGuard(path.clone());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let bridge = self.clone();
        tokio::spawn(async move {
            // Bound in-flight sockets, not just commands, so idle clients cannot grow daemon RAM.
            let slots = Arc::new(tokio::sync::Semaphore::new(4));
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    continue;
                };
                let bridge = bridge.clone();
                let out = out.clone();
                tokio::spawn(async move {
                    let _slot = slot;
                    let _ =
                        tokio::time::timeout(Duration::from_secs(22), bridge.serve(stream, out))
                            .await;
                });
            }
        });
        Ok(guard)
    }

    async fn serve(
        &self,
        stream: UnixStream,
        out: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        use tokio::io::AsyncReadExt;
        let (reader, mut writer) = stream.into_split();
        let mut line = String::new();
        BufReader::new(reader.take(MAX_REQUEST_BYTES + 1))
            .read_line(&mut line)
            .await?;
        ensure!(
            line.len() as u64 <= MAX_REQUEST_BYTES && line.ends_with('\n'),
            "Browser request too large or incomplete"
        );
        let response = match serde_json::from_str::<LocalRequest>(&line)? {
            LocalRequest::Probe { session_id } => {
                let count = self
                    .0
                    .lock()
                    .unwrap()
                    .bindings
                    .get(&session_id)
                    .map_or(0, HashSet::len);
                BrowserResponse::Value {
                    value: json!(count),
                }
            }
            LocalRequest::Execute {
                session_id,
                command,
            } => self.execute(session_id, command, out).await,
        };
        let mut bytes = serde_json::to_vec(&response)?;
        bytes.push(b'\n');
        writer.write_all(&bytes).await?;
        Ok(())
    }

    async fn execute(
        &self,
        session_id: String,
        command: BrowserCommand,
        out: mpsc::UnboundedSender<ServerEvent>,
    ) -> BrowserResponse {
        let (id, binding_id, rx) = {
            let mut state = self.0.lock().unwrap();
            let Some(bindings) = state.bindings.get(&session_id) else {
                return error("No docked browser is bound to this session");
            };
            if bindings.len() != 1 {
                return error(
                    "Session has browsers in multiple desktop windows; close the extra pane",
                );
            }
            let binding_id = bindings.iter().next().unwrap().clone();
            if state.pending.len() >= 4 {
                return error("Browser bridge is busy; retry shortly");
            }
            state.next_id += 1;
            let id = state.next_id;
            let (tx, rx) = oneshot::channel();
            state.pending.insert(
                id,
                Pending {
                    session_id: session_id.clone(),
                    binding_id: binding_id.clone(),
                    tx,
                },
            );
            (id, binding_id, rx)
        };
        let response = if out
            .send(ServerEvent::BrowserCommand {
                request_id: id,
                session_id,
                binding_id,
                command,
            })
            .is_err()
        {
            error("Desktop disconnected")
        } else {
            match tokio::time::timeout(Duration::from_secs(18), rx).await {
                Ok(Ok(response)) => response,
                _ => error("Desktop did not answer the browser command"),
            }
        };
        self.0.lock().unwrap().pending.remove(&id);
        response
    }
}

fn socket_root(home: &Path) -> PathBuf {
    home.join(".multibot/browser-control")
}

fn prune_dead_sockets(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "sock")
            || !entry.file_type().is_ok_and(|kind| kind.is_socket())
        {
            continue;
        }
        let Some(pid) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        #[cfg(target_os = "linux")]
        let dead = matches!(std::fs::metadata(format!("/proc/{pid}")), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        #[cfg(not(target_os = "linux"))]
        let dead = false;
        if dead || socket_refused(&path) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn socket_refused(path: &Path) -> bool {
    // Probe without blocking startup when a live daemon's accept queue is full.
    unsafe {
        let fd = libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        );
        if fd < 0 {
            return false;
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let mut address: libc::sockaddr_un = std::mem::zeroed();
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let bytes = path.as_os_str().as_encoded_bytes();
        if bytes.len() >= address.sun_path.len() {
            return false;
        }
        for (dest, byte) in address.sun_path.iter_mut().zip(bytes) {
            *dest = *byte as libc::c_char;
        }
        libc::connect(
            fd.as_raw_fd(),
            &address as *const _ as *const libc::sockaddr,
            std::mem::size_of_val(&address) as libc::socklen_t,
        ) == -1
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::ConnectionRefused
    }
}

fn install_browser_shim(home: &Path) -> Result<()> {
    use std::io::{Read, Write};
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&bin)?;
    let path = bin.join("multibot-browser");
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Ok(());
            }
            let mut prefix = String::new();
            std::fs::File::open(&path)?
                .take(128)
                .read_to_string(&mut prefix)?;
            if !prefix.starts_with("# multibot-browser-shim\n")
                && !prefix.starts_with("#!/usr/bin/env bash\n# multibot-browser-shim\n")
            {
                return Ok(());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let temp = bin.join(format!(
        ".multibot-browser-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&temp)?;
        file.write_all(b"#!/usr/bin/env bash\n# multibot-browser-shim\nexec \"${MULTIBOT_BIN:-$HOME/.multibot/multibotd}\" browser \"$@\"\n")?;
        file.set_permissions(std::fs::Permissions::from_mode(0o755))?;
        drop(file);
        std::fs::rename(&temp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

const BROWSER_SKILL: &str = r#"---
name: multibot-browser
description: Use whenever the user asks to look at, read, screenshot, click, fill, navigate, or drive their docked Chrome browser pane in Multibot. NEVER use legacy multiprompt-browser or zsb for Multibot sessions.
---
<!-- multibot-browser-skill -->

# Multibot browser

Control this Multibot session's docked Chrome browser pane with `multibot-browser`.
NEVER use legacy `multiprompt-browser` or `zsb` for Multibot sessions.
The current session is auto-targeted through $MULTIBOT_SESSION_ID.

Start with `multibot-browser status` and `multibot-browser tabs`.
`status` reports `mode`: `docked` (the user's pane), `computer` (the shared VPS
Computer Chrome, used when no pane is bound) or `none`. Only the user opens the
docked pane; if you need it, ask them to press `Alt+A`.
If several tabs are open, use their target IDs from `tabs` with `activate`.
In `computer` mode every session shares one Chrome: `navigate` reuses your tab,
you keep at most 3 tabs (the oldest is closed for a new one), idle tabs close
after 30 minutes, and tabs marked `human` belong to a person and are never closed.

```bash
multibot-browser status
multibot-browser tabs
multibot-browser activate <target_id>
multibot-browser text
multibot-browser screenshot -o /tmp/pane.png
multibot-browser navigate "<url>"
multibot-browser new-tab "<url>"
multibot-browser close-tab <target_id>
multibot-browser click "<selector>"
multibot-browser type "<selector>" "<text>"
multibot-browser eval "<js>"
multibot-browser cdp <Method> '<json>'
```

Replace angle-bracket placeholders with real values. Use CSS selectors for click
and type, a JavaScript expression for eval, and a CDP method plus a JSON object
for cdp (for example `multibot-browser cdp Page.getFrameTree '{}'`).
Use `navigate`, not `open`. Results are JSON; `screenshot -o` saves the image
on this server at the requested path.

If `~/.local/bin` is not on PATH, replace `multibot-browser` with
`"${MULTIBOT_BIN:-$HOME/.multibot/multibotd}" browser`, for example:

```bash
"${MULTIBOT_BIN:-$HOME/.multibot/multibotd}" browser tabs
```
"#;

fn install_browser_skill(home: &Path) -> Result<()> {
    use std::io::Write;
    let mut outcome = Ok(());
    for root in [".claude", ".codex", ".gemini/antigravity-cli", ".agents"] {
        let root = home.join(root);
        if !root.is_dir() {
            continue;
        }
        let result = (|| -> Result<()> {
            let directory = root.join("skills/multibot-browser");
            match std::fs::symlink_metadata(&directory) {
                Ok(metadata) if !metadata.is_dir() => return Ok(()),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            let path = directory.join("SKILL.md");
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    if !metadata.is_file() {
                        return Ok(());
                    }
                    let current = std::fs::read_to_string(&path)?;
                    if !current.contains("<!-- multibot-browser-skill -->")
                        || current == BROWSER_SKILL
                    {
                        return Ok(());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            std::fs::create_dir_all(&directory)?;
            let temp = directory.join(format!(
                ".SKILL.md-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ));
            let result = (|| -> Result<()> {
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o644)
                    .open(&temp)?;
                file.write_all(BROWSER_SKILL.as_bytes())?;
                file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
                drop(file);
                std::fs::rename(&temp, &path)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(temp);
            }
            result
        })();
        if let Err(error) = result {
            outcome = Err(error);
        }
    }
    outcome
}

async fn exchange(path: &Path, request: &LocalRequest) -> Result<BrowserResponse> {
    use tokio::io::AsyncReadExt;
    let stream = UnixStream::connect(path).await?;
    let (read, mut write) = stream.into_split();
    let mut bytes = serde_json::to_vec(request)?;
    ensure!(
        bytes.len() < MAX_REQUEST_BYTES as usize,
        "Browser command exceeds 64 KiB"
    );
    bytes.push(b'\n');
    write.write_all(&bytes).await?;
    let mut line = String::new();
    BufReader::new(read.take(MAX_BROWSER_RESULT_BYTES as u64 + 1))
        .read_line(&mut line)
        .await?;
    ensure!(
        line.len() <= MAX_BROWSER_RESULT_BYTES + 1 && line.ends_with('\n'),
        "Browser response too large or incomplete"
    );
    Ok(serde_json::from_str(&line)?)
}

pub(crate) fn cli(args: &[String]) -> Result<()> {
    if args.is_empty() || args == ["--help"] {
        println!(
            "multibotd browser [--session <id>] [--daemon <pid>] navigate <url>|tabs|activate <target>|new-tab [url]|close-tab <target>|text|click <selector>|type <selector> <text>|eval <expression>|screenshot [-o <path> | --output <path>]|status|cdp <method> <params-json>\n--session defaults to $MULTIBOT_SESSION_ID. Commands use the session's docked Desktop browser pane, or the shared VPS Computer Chrome (MULTIBOT_COMPUTER_CDP_URL, ~/.multibot/computer-browser-profile/DevToolsActivePort or 127.0.0.1:9222) when no pane is bound. Results are JSON; screenshots contain base64 PNG (or JPEG fallback) data unless saved with -o. status reports bound, mode (docked, computer or none) and the session's tab count."
        );
        return Ok(());
    }
    let BrowserArgs {
        session_id,
        daemon,
        command,
        output,
    } = parse_args(args)?;
    let home = dirs::home_dir().context("Home directory unavailable")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let discovery = CdpDiscovery::from_env(&home);
    let response = runtime.block_on(request_browser(
        &home,
        session_id,
        daemon,
        command,
        &discovery,
    ))?;
    if let Some(path) = output
        && !matches!(response, BrowserResponse::Error { .. })
    {
        println!("{}", write_screenshot(&path, &response)?);
    } else {
        println!("{}", serde_json::to_string(&response)?);
    }
    if let BrowserResponse::Error { message } = response {
        bail!("{message}");
    }
    Ok(())
}

const NO_BROWSER: &str = "No browser for this session: no docked Desktop browser pane is bound (the user opens it with Alt+A in Multibot Desktop) and no VPS Computer Chrome is reachable (start Chrome with --remote-debugging-port=9222 on this server or set MULTIBOT_COMPUTER_CDP_URL=http://127.0.0.1:<port>)";

/// Desktop bridge sockets whose daemon has a docked pane bound for `session_id`.
async fn docked_sockets(home: &Path, session_id: &str, daemon: Option<u32>) -> Vec<PathBuf> {
    let root = socket_root(home);
    let candidates: Vec<PathBuf> = match daemon {
        Some(pid) => vec![root.join(format!("{pid}.sock"))],
        None => std::fs::read_dir(&root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|extension| extension == "sock"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    };
    let mut matching = Vec::new();
    for path in candidates {
        let probe = LocalRequest::Probe {
            session_id: session_id.to_owned(),
        };
        if let Ok(Ok(BrowserResponse::Value { value })) =
            tokio::time::timeout(Duration::from_secs(1), exchange(&path, &probe)).await
            && value.as_u64().is_some_and(|count| count > 0)
        {
            matching.push(path);
        }
    }
    matching
}

/// Routes to the session's docked Desktop pane first, then to the shared VPS Computer Chrome.
async fn request_browser(
    home: &Path,
    session_id: String,
    daemon: Option<u32>,
    command: Option<BrowserCommand>,
    discovery: &CdpDiscovery,
) -> Result<BrowserResponse> {
    let status = command.is_none();
    let matching = docked_sockets(home, &session_id, daemon).await;
    ensure!(
        matching.len() <= 1,
        "Session is connected to multiple desktops; use --daemon <pid>"
    );
    if let Some(socket) = matching.first() {
        let response = tokio::time::timeout(
            Duration::from_secs(21),
            exchange(
                socket,
                &LocalRequest::Execute {
                    session_id,
                    command: command.unwrap_or(BrowserCommand::Tabs),
                },
            ),
        )
        .await
        .context("Browser bridge timed out")??;
        return Ok(match response {
            BrowserResponse::Tabs { tabs } if status => {
                browser_status(BrowserMode::Docked, tabs.len())
            }
            response => response,
        });
    }
    let Some(endpoint) = discovery.discover().await? else {
        if status {
            return Ok(browser_status(BrowserMode::None, 0));
        }
        bail!("{NO_BROWSER}");
    };
    let computer = ComputerBrowser::new(home, endpoint);
    Ok(match command {
        Some(command) => computer.execute(&session_id, command).await,
        None => match computer.status(&session_id).await {
            Ok(tabs) => browser_status(BrowserMode::Computer, tabs),
            Err(error) => BrowserResponse::Error {
                message: format!("{error:#}"),
            },
        },
    })
}

#[derive(Clone, Copy)]
enum BrowserMode {
    Docked,
    Computer,
    None,
}

fn browser_status(mode: BrowserMode, tabs: usize) -> BrowserResponse {
    let (bound, mode) = match mode {
        BrowserMode::Docked => (true, "docked"),
        BrowserMode::Computer => (true, "computer"),
        BrowserMode::None => (false, "none"),
    };
    BrowserResponse::Value {
        value: json!({"bound": bound, "mode": mode, "tabs": tabs}),
    }
}

fn write_screenshot(path: &Path, response: &BrowserResponse) -> Result<serde_json::Value> {
    let BrowserResponse::Value { value } = response else {
        bail!("Expected screenshot data")
    };
    let data = value["data"].as_str().context("Missing screenshot data")?;
    let bytes = STANDARD.decode(data).context("Invalid screenshot base64")?;
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).context("Could not create screenshot directory")?;
    }
    std::fs::write(path, &bytes).context("Could not write screenshot")?;
    Ok(json!({"result":"ok", "path":path, "bytes":bytes.len()}))
}

#[derive(Debug, PartialEq)]
struct BrowserArgs {
    session_id: String,
    daemon: Option<u32>,
    // status probes the bridge and requests Tabs without forwarding a new protocol command.
    command: Option<BrowserCommand>,
    output: Option<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<BrowserArgs> {
    parse_args_with_session(args, std::env::var("MULTIBOT_SESSION_ID").ok())
}

fn parse_args_with_session(
    args: &[String],
    default_session: Option<String>,
) -> Result<BrowserArgs> {
    let mut args = args.iter().map(String::as_str);
    let mut session = None;
    let mut daemon = None;
    let next = loop {
        match args.next().context("Missing browser command")? {
            "--session" => {
                session = Some(
                    args.next()
                        .filter(|s| !s.trim().is_empty() && !s.starts_with("--"))
                        .context("Missing --session <id>")?
                        .to_owned(),
                );
            }
            "--daemon" => daemon = Some(args.next().context("Missing daemon PID")?.parse::<u32>()?),
            command => break command,
        }
    };
    let session_id = session
        .or(default_session.filter(|s| !s.trim().is_empty()))
        .context("Specify --session <id> or set MULTIBOT_SESSION_ID")?;
    let mut output = None;
    let mut arg = || {
        args.next()
            .context("Missing command argument")
            .map(str::to_owned)
    };
    let mut command = if next == "status" {
        None
    } else {
        Some(match next {
            "navigate" => BrowserCommand::Navigate { url: arg()? },
            "tabs" => BrowserCommand::Tabs,
            "activate" => BrowserCommand::ActivateTab { target_id: arg()? },
            "new-tab" => BrowserCommand::NewTab { url: None },
            "close-tab" => BrowserCommand::CloseTab { target_id: arg()? },
            "text" => BrowserCommand::ReadText,
            "click" => BrowserCommand::Click { selector: arg()? },
            "type" => BrowserCommand::Type {
                selector: arg()?,
                text: arg()?,
            },
            "eval" => BrowserCommand::Eval { expression: arg()? },
            "screenshot" => BrowserCommand::Screenshot,
            "cdp" => BrowserCommand::RawCdp {
                method: arg()?,
                params: serde_json::from_str(&arg()?)?,
            },
            _ => bail!("Unknown browser command; run multibotd browser --help"),
        })
    };
    if let Some(BrowserCommand::NewTab { url }) = command.as_mut() {
        *url = args.next().map(str::to_owned);
    }
    if next == "screenshot"
        && let Some(option) = args.next()
    {
        ensure!(
            matches!(option, "-o" | "--output"),
            "Expected screenshot [-o <path> | --output <path>]"
        );
        output = Some(PathBuf::from(
            args.next()
                .filter(|s| !s.is_empty())
                .context("Missing screenshot output path")?,
        ));
    }
    ensure!(
        args.next().is_none(),
        "Unexpected extra arguments; quote text and expressions"
    );
    Ok(BrowserArgs {
        session_id,
        daemon,
        command,
        output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_computer_chrome() -> CdpDiscovery {
        CdpDiscovery {
            env_url: None,
            port_file: None,
            default_addr: None,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("mb-browser-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn cli_defaults_session_parses_status_and_screenshot_output() {
        let parse = |args: &[&str], session: Option<&str>| {
            parse_args_with_session(
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                session.map(str::to_owned),
            )
        };
        assert_eq!(
            parse(&["tabs"], Some("env-session")).unwrap().session_id,
            "env-session"
        );
        assert_eq!(
            parse(&["--session", "explicit", "status"], Some("env-session")).unwrap(),
            BrowserArgs {
                session_id: "explicit".into(),
                daemon: None,
                command: None,
                output: None,
            }
        );
        assert_eq!(
            parse(&["--daemon", "123", "--session", "a", "tabs"], None)
                .unwrap()
                .daemon,
            Some(123)
        );
        assert!(parse(&["status"], Some("a")).unwrap().command.is_none());
        for session in [None, Some(""), Some(" ")] {
            let error = parse(&["text"], session).unwrap_err().to_string();
            assert!(error.contains("--session <id>") && error.contains("MULTIBOT_SESSION_ID"));
        }
        for flag in ["-o", "--output"] {
            let args = parse(&["screenshot", flag, "/tmp/shot.png"], Some("a")).unwrap();
            assert_eq!(args.command, Some(BrowserCommand::Screenshot));
            assert_eq!(args.output, Some(PathBuf::from("/tmp/shot.png")));
            assert!(parse(&["screenshot", flag], Some("a")).is_err());
        }
        for args in [
            &["screenshot", "extra"][..],
            &["screenshot", "-o", "a", "--output", "b"],
            &["status", "extra"],
        ] {
            assert!(parse(args, Some("a")).is_err());
        }
    }

    #[test]
    fn screenshot_file_write_decodes_base64_and_creates_parents() {
        let dir = temp_dir("image");
        let path = dir.join("nested/shot.png");
        let bytes = b"\x89PNG\r\n\x1a\n\0\xff";
        let response = BrowserResponse::Value {
            value: json!({"data":STANDARD.encode(bytes)}),
        };
        assert_eq!(
            write_screenshot(&path, &response).unwrap(),
            json!({"result":"ok", "path":path, "bytes":bytes.len()})
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(
            write_screenshot(
                &path,
                &BrowserResponse::Value {
                    value: json!({"data":"!invalid"})
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pruning_removes_dead_sockets_but_not_our_socket_or_live_listeners() {
        let dir = temp_dir("prune");
        let our_path = dir.join(format!("{}.sock", std::process::id()));
        drop(std::os::unix::net::UnixListener::bind(&our_path).unwrap());
        let regular_path = dir.join("0.sock");
        // Use the parent process PID so /proc exists even though this test owns the listener.
        let parent_path = dir.join(format!("{}.sock", unsafe { libc::getppid() }));
        let live = std::os::unix::net::UnixListener::bind(&parent_path).unwrap();
        let dead_path = dir.join(format!("{}.sock", u32::MAX));
        drop(std::os::unix::net::UnixListener::bind(&dead_path).unwrap());
        let refused_path = dir.join("1.sock");
        drop(std::os::unix::net::UnixListener::bind(&refused_path).unwrap());
        assert!(socket_refused(&refused_path));
        std::fs::write(&regular_path, "not a socket").unwrap();
        prune_dead_sockets(&dir);
        assert!(!dead_path.exists());
        assert!(!refused_path.exists());
        assert!(our_path.exists());
        assert!(parent_path.exists());
        assert!(regular_path.exists());
        drop(live);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shim_install_updates_only_managed_files() {
        let home = temp_dir("shim");
        assert!(!home.join(".local/bin").exists());
        install_browser_shim(&home).unwrap();
        let bin = home.join(".local/bin");
        let path = bin.join("multibot-browser");
        let expected = std::fs::read_to_string(&path).unwrap();
        assert!(
            expected.contains("exec \"${MULTIBOT_BIN:-$HOME/.multibot/multibotd}\" browser \"$@\"")
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );
        std::fs::write(&path, "# multibot-browser-shim\nold wrapper\n").unwrap();
        install_browser_shim(&home).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        install_browser_shim(&home).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        std::fs::write(&path, "#!/bin/sh\necho custom\n").unwrap();
        install_browser_shim(&home).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "#!/bin/sh\necho custom\n"
        );
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(bin.join("missing-custom"), &path).unwrap();
        install_browser_shim(&home).unwrap();
        assert!(std::fs::symlink_metadata(&path).unwrap().is_symlink());
        std::fs::remove_file(&path).unwrap();
        let custom = bin.join("custom-shim");
        let contents = "# multibot-browser-shim\ncustom symlink target\n";
        std::fs::write(&custom, contents).unwrap();
        std::os::unix::fs::symlink(&custom, &path).unwrap();
        install_browser_shim(&home).unwrap();
        assert_eq!(std::fs::read_link(&path).unwrap(), custom);
        assert_eq!(std::fs::read_to_string(&custom).unwrap(), contents);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn skill_install_uses_only_existing_harness_roots() {
        let home = temp_dir("skill-roots");
        let roots = [".claude", ".codex", ".gemini/antigravity-cli", ".agents"];
        install_browser_skill(&home).unwrap();
        for root in roots {
            assert!(!home.join(root).exists());
        }
        assert!(!home.join(".gemini").exists());
        for root in roots {
            std::fs::create_dir_all(home.join(root)).unwrap();
        }
        install_browser_skill(&home).unwrap();
        for root in roots {
            let path = home.join(root).join("skills/multibot-browser/SKILL.md");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), BROWSER_SKILL);
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn skill_install_updates_only_changed_managed_files() {
        use std::os::unix::fs::MetadataExt;
        let home = temp_dir("skill-update");
        let directory = home.join(".claude/skills/multibot-browser");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("SKILL.md");
        std::fs::write(&path, "<!-- multibot-browser-skill -->\nold skill\n").unwrap();
        install_browser_skill(&home).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), BROWSER_SKILL);
        let before = std::fs::metadata(&path).unwrap();
        install_browser_skill(&home).unwrap();
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(before.ino(), after.ino());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        std::fs::write(&path, "my custom browser skill\n").unwrap();
        install_browser_skill(&home).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "my custom browser skill\n"
        );
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn skill_install_preserves_directory_and_file_symlinks() {
        let home = temp_dir("skill-symlinks");
        let custom = home.join("custom-skill");
        std::fs::create_dir_all(&custom).unwrap();
        let contents = "<!-- multibot-browser-skill -->\nuser symlink target\n";
        std::fs::write(custom.join("SKILL.md"), contents).unwrap();
        for root in [".claude", ".codex"] {
            let skills = home.join(root).join("skills");
            std::fs::create_dir_all(&skills).unwrap();
            let directory = skills.join("multibot-browser");
            std::os::unix::fs::symlink(&custom, &directory).unwrap();
            install_browser_skill(&home).unwrap();
            assert_eq!(std::fs::read_link(&directory).unwrap(), custom);
            assert_eq!(
                std::fs::read_to_string(custom.join("SKILL.md")).unwrap(),
                contents
            );
        }
        for (root, target) in [
            (".agents", custom.join("SKILL.md")),
            (".gemini/antigravity-cli", home.join("missing-skill")),
        ] {
            let directory = home.join(root).join("skills/multibot-browser");
            std::fs::create_dir_all(&directory).unwrap();
            let path = directory.join("SKILL.md");
            std::os::unix::fs::symlink(&target, &path).unwrap();
            install_browser_skill(&home).unwrap();
            assert_eq!(std::fs::read_link(&path).unwrap(), target);
        }
        assert_eq!(
            std::fs::read_to_string(custom.join("SKILL.md")).unwrap(),
            contents
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn skill_install_preserves_dangling_directory_symlinks() {
        let home = temp_dir("skill-dangling-directory");
        let skills = home.join(".claude/skills");
        std::fs::create_dir_all(&skills).unwrap();
        let directory = skills.join("multibot-browser");
        let target = home.join("missing-custom-directory");
        std::os::unix::fs::symlink(&target, &directory).unwrap();
        install_browser_skill(&home).unwrap();
        assert_eq!(std::fs::read_link(&directory).unwrap(), target);
        assert!(!target.exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn embedded_skill_documents_supported_browser_commands() {
        assert!(BROWSER_SKILL.starts_with("---\nname: multibot-browser\ndescription: "));
        assert!(BROWSER_SKILL.contains("\n---\n<!-- multibot-browser-skill -->\n"));
        for command in [
            "status",
            "tabs",
            "activate <target_id>",
            "text",
            "screenshot -o /tmp/pane.png",
            "navigate \"<url>\"",
            "click \"<selector>\"",
            "type \"<selector>\" \"<text>\"",
            "eval \"<js>\"",
            "cdp <Method> '<json>'",
            "new-tab \"<url>\"",
            "close-tab <target_id>",
        ] {
            assert!(BROWSER_SKILL.contains(&format!("multibot-browser {command}\n")));
        }
        for args in [
            vec!["status"],
            vec!["tabs"],
            vec!["activate", "target"],
            vec!["text"],
            vec!["screenshot", "-o", "/tmp/pane.png"],
            vec!["navigate", "https://example.com"],
            vec!["click", "#button"],
            vec!["type", "#input", "text"],
            vec!["eval", "document.title"],
            vec!["cdp", "Page.getFrameTree", "{}"],
            vec!["new-tab"],
            vec!["new-tab", "https://example.com"],
            vec!["close-tab", "target"],
        ] {
            assert!(
                parse_args_with_session(
                    &args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(),
                    Some("session".into())
                )
                .is_ok()
            );
        }
        for required in [
            "$MULTIBOT_SESSION_ID",
            "\"${MULTIBOT_BIN:-$HOME/.multibot/multibotd}\" browser",
            "Alt+A",
            "NEVER use legacy `multiprompt-browser` or `zsb`",
        ] {
            assert!(BROWSER_SKILL.contains(required));
        }
    }

    #[tokio::test]
    async fn startup_installs_skills_despite_individual_install_failures() {
        let home = temp_dir("skill-startup");
        std::fs::write(home.join(".local"), "not a directory").unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude/skills"), "not a directory").unwrap();
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let (out, _rx) = mpsc::unbounded_channel();
        let guard = BrowserBridge::default().listen(&home, out).unwrap();
        assert_eq!(
            std::fs::read_to_string(home.join(".codex/skills/multibot-browser/SKILL.md")).unwrap(),
            BROWSER_SKILL
        );
        assert_eq!(
            std::fs::read_to_string(home.join(".claude/skills")).unwrap(),
            "not a directory"
        );
        drop(guard);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn status_reports_missing_unbound_and_bound_browsers() {
        let home = temp_dir("status");
        for daemon in [None, Some(std::process::id())] {
            assert_eq!(
                request_browser(&home, "a".into(), daemon, None, &no_computer_chrome())
                    .await
                    .unwrap(),
                browser_status(BrowserMode::None, 0)
            );
        }
        let bridge = BrowserBridge::default();
        let (out, mut rx) = mpsc::unbounded_channel();
        let guard = bridge.listen(&home, out).unwrap();
        assert_eq!(
            request_browser(&home, "a".into(), None, None, &no_computer_chrome())
                .await
                .unwrap(),
            browser_status(BrowserMode::None, 0)
        );
        assert!(rx.try_recv().is_err());
        bridge.handle(ClientRequest::BrowserBind {
            session_id: "a".into(),
            binding_id: "window-a".into(),
        });
        let discovery = no_computer_chrome();
        let request = request_browser(&home, "a".into(), None, None, &discovery);
        let desktop = async {
            let ServerEvent::BrowserCommand {
                request_id,
                binding_id,
                command,
                ..
            } = rx.recv().await.unwrap()
            else {
                panic!()
            };
            assert_eq!(command, BrowserCommand::Tabs);
            bridge.handle(ClientRequest::BrowserResult {
                request_id,
                binding_id,
                response: BrowserResponse::Tabs {
                    tabs: vec![multibot_proto::BrowserTarget {
                        target_id: "page-a".into(),
                        url: "about:blank".into(),
                        title: "A".into(),
                        active: true,
                        human: false,
                    }],
                },
            });
        };
        let (response, _) = tokio::join!(request, desktop);
        assert_eq!(
            serde_json::to_value(response.unwrap()).unwrap(),
            json!({"result":"value", "value":{"bound":true,"mode":"docked","tabs":1}})
        );
        drop(guard);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn docked_pane_wins_and_unbound_sessions_fall_back_to_computer_chrome() {
        let chrome = crate::computer_browser::fake::FakeChrome::start(&["human-1"]).await;
        let discovery = CdpDiscovery {
            env_url: Some(format!("http://{}", chrome.addr)),
            port_file: None,
            default_addr: None,
        };
        let home = temp_dir("fallback");
        let bridge = BrowserBridge::default();
        let (out, mut rx) = mpsc::unbounded_channel();
        let guard = bridge.listen(&home, out).unwrap();
        bridge.handle(ClientRequest::BrowserBind {
            session_id: "docked".into(),
            binding_id: "window-a".into(),
        });
        let request = request_browser(
            &home,
            "docked".into(),
            None,
            Some(BrowserCommand::ReadText),
            &discovery,
        );
        let desktop = async {
            let ServerEvent::BrowserCommand {
                request_id,
                binding_id,
                command,
                ..
            } = rx.recv().await.unwrap()
            else {
                panic!()
            };
            assert_eq!(command, BrowserCommand::ReadText);
            bridge.handle(ClientRequest::BrowserResult {
                request_id,
                binding_id,
                response: BrowserResponse::Value {
                    value: json!("docked page"),
                },
            });
        };
        let (response, _) = tokio::join!(request, desktop);
        assert_eq!(
            response.unwrap(),
            BrowserResponse::Value {
                value: json!("docked page")
            }
        );
        assert_eq!(chrome.page_ids(), ["human-1"]);
        let navigate = Some(BrowserCommand::Navigate {
            url: "https://example.com".into(),
        });
        let BrowserResponse::Value { value } =
            request_browser(&home, "unbound".into(), None, navigate, &discovery)
                .await
                .unwrap()
        else {
            panic!()
        };
        assert_eq!(value["target_id"], "agent-1");
        assert!(rx.try_recv().is_err());
        assert_eq!(chrome.page_ids(), ["human-1", "agent-1"]);
        assert_eq!(
            request_browser(&home, "unbound".into(), None, None, &discovery)
                .await
                .unwrap(),
            browser_status(BrowserMode::Computer, 1)
        );
        drop(guard);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn no_browser_error_names_both_options_and_cdp_urls_stay_loopback() {
        let home = temp_dir("no-browser");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let unreachable = CdpDiscovery {
            env_url: Some(format!("http://{}", closed.local_addr().unwrap())),
            port_file: None,
            default_addr: None,
        };
        drop(closed);
        let error = request_browser(
            &home,
            "a".into(),
            None,
            Some(BrowserCommand::ReadText),
            &unreachable,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("Alt+A") && error.contains("VPS Computer Chrome"));
        assert_eq!(
            serde_json::to_value(
                request_browser(&home, "a".into(), None, None, &unreachable)
                    .await
                    .unwrap()
            )
            .unwrap(),
            json!({"result":"value", "value":{"bound":false,"mode":"none","tabs":0}})
        );
        for url in ["http://example.com:9222", "http://10.0.0.5:9222"] {
            let remote = CdpDiscovery {
                env_url: Some(url.into()),
                port_file: None,
                default_addr: None,
            };
            assert!(
                request_browser(&home, "a".into(), None, None, &remote)
                    .await
                    .is_err()
            );
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn bridge_routes_responses_only_to_the_bound_session_and_cleans_pending() {
        let bridge = BrowserBridge::default();
        for (session, binding) in [("a", "window-a"), ("b", "window-b")] {
            bridge.handle(ClientRequest::BrowserBind {
                session_id: session.into(),
                binding_id: binding.into(),
            });
        }
        let (out, mut rx) = mpsc::unbounded_channel();
        let request = bridge.execute("a".into(), BrowserCommand::ReadText, out);
        let desktop = async {
            let ServerEvent::BrowserCommand {
                request_id,
                session_id,
                binding_id,
                command,
            } = rx.recv().await.unwrap()
            else {
                panic!()
            };
            assert_eq!(session_id, "a");
            assert_eq!(binding_id, "window-a");
            assert_eq!(command, BrowserCommand::ReadText);
            bridge.handle(ClientRequest::BrowserResult {
                request_id,
                binding_id: "window-b".into(),
                response: BrowserResponse::Value {
                    value: json!("wrong page"),
                },
            });
            assert!(bridge.0.lock().unwrap().pending.contains_key(&request_id));
            bridge.handle(ClientRequest::BrowserResult {
                request_id,
                binding_id,
                response: BrowserResponse::Value {
                    value: json!("page A"),
                },
            });
        };
        let (response, _) = tokio::join!(request, desktop);
        assert_eq!(
            response,
            BrowserResponse::Value {
                value: json!("page A")
            }
        );
        assert!(bridge.0.lock().unwrap().pending.is_empty());
    }

    #[tokio::test]
    async fn local_socket_roundtrip_unbind_and_ambiguous_windows_fail_closed() {
        let home = std::env::temp_dir().join(format!("mb-cdp-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let bridge = BrowserBridge::default();
        let (out, mut rx) = mpsc::unbounded_channel();
        let guard = bridge.listen(&home, out).unwrap();
        bridge.handle(ClientRequest::BrowserBind {
            session_id: "a".into(),
            binding_id: "first".into(),
        });
        let path = guard.0.clone();
        assert_eq!(
            exchange(
                &path,
                &LocalRequest::Probe {
                    session_id: "a".into()
                }
            )
            .await
            .unwrap(),
            BrowserResponse::Value { value: json!(1) }
        );
        let command = LocalRequest::Execute {
            session_id: "a".into(),
            command: BrowserCommand::Screenshot,
        };
        let overhead = serde_json::to_vec(&BrowserResponse::Value {
            value: json!({"data":""}),
        })
        .unwrap()
        .len();
        let screenshot = BrowserResponse::Value {
            value: json!({"data":"A".repeat(MAX_BROWSER_RESULT_BYTES - overhead)}),
        };
        let request = exchange(&path, &command);
        let desktop = async {
            let ServerEvent::BrowserCommand {
                request_id,
                binding_id,
                ..
            } = rx.recv().await.unwrap()
            else {
                panic!()
            };
            bridge.handle(ClientRequest::BrowserResult {
                request_id,
                binding_id,
                response: screenshot.clone(),
            });
        };
        let (response, _) = tokio::join!(request, desktop);
        assert_eq!(response.unwrap(), screenshot);
        bridge.handle(ClientRequest::BrowserBind {
            session_id: "a".into(),
            binding_id: "second".into(),
        });
        assert!(matches!(
            exchange(
                &path,
                &LocalRequest::Execute {
                    session_id: "a".into(),
                    command: BrowserCommand::Tabs
                }
            )
            .await
            .unwrap(),
            BrowserResponse::Error { .. }
        ));
        bridge.handle(ClientRequest::BrowserUnbind {
            session_id: "a".into(),
            binding_id: "first".into(),
        });
        bridge.handle(ClientRequest::BrowserUnbind {
            session_id: "a".into(),
            binding_id: "second".into(),
        });
        assert_eq!(
            exchange(
                &path,
                &LocalRequest::Probe {
                    session_id: "a".into()
                }
            )
            .await
            .unwrap(),
            BrowserResponse::Value { value: json!(0) }
        );
        drop(guard);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn cli_parses_typed_commands_and_rejects_extra_arguments() {
        let parse = |s: &[&str]| parse_args(&s.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            parse(&[
                "--session",
                "a",
                "--daemon",
                "123",
                "type",
                "#input",
                "a\nb"
            ])
            .unwrap(),
            BrowserArgs {
                session_id: "a".into(),
                daemon: Some(123),
                command: Some(BrowserCommand::Type {
                    selector: "#input".into(),
                    text: "a\nb".into()
                }),
                output: None,
            }
        );
        assert!(parse(&["--session", "a", "eval", "1", "extra"]).is_err());
        assert!(parse(&["--session", "a", "cdp", "Page.reload", "not-json"]).is_err());
    }

    #[test]
    fn cli_parses_new_tab_with_optional_url_and_close_tab() {
        let command = |args: &[&str]| {
            parse_args_with_session(
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                Some("a".into()),
            )
            .map(|parsed| parsed.command)
        };
        assert_eq!(
            command(&["new-tab"]).unwrap(),
            Some(BrowserCommand::NewTab { url: None })
        );
        assert_eq!(
            command(&["new-tab", "https://example.com"]).unwrap(),
            Some(BrowserCommand::NewTab {
                url: Some("https://example.com".into())
            })
        );
        assert_eq!(
            command(&["close-tab", "page-a"]).unwrap(),
            Some(BrowserCommand::CloseTab {
                target_id: "page-a".into()
            })
        );
        assert!(command(&["close-tab"]).is_err());
        assert!(command(&["new-tab", "https://a.example", "extra"]).is_err());
    }
}
