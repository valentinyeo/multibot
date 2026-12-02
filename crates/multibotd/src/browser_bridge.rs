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
    if !bin.is_dir() {
        return Ok(());
    }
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
            "multibotd browser [--session <id>] [--daemon <pid>] navigate <url>|tabs|activate <target>|text|click <selector>|type <selector> <text>|eval <expression>|screenshot [-o <path> | --output <path>]|status|cdp <method> <params-json>\n--session defaults to $MULTIBOT_SESSION_ID. Open the session's docked browser first. Results are JSON; screenshots contain base64 PNG (or JPEG fallback) data unless saved with -o. status reports whether the session is bound and its tab count."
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
    let response = runtime.block_on(request_browser(&home, session_id, daemon, command))?;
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

async fn request_browser(
    home: &Path,
    session_id: String,
    daemon: Option<u32>,
    command: Option<BrowserCommand>,
) -> Result<BrowserResponse> {
    let status = command.is_none();
    let command = command.unwrap_or(BrowserCommand::Tabs);
    let root = socket_root(home);
    let mut candidates = Vec::new();
    if let Some(pid) = daemon {
        candidates.push(root.join(format!("{pid}.sock")));
    } else {
        let entries = match std::fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(e) if status && e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(browser_status(false, 0));
            }
            Err(e) => return Err(e).context("No connected Multibot desktop browser bridge"),
        };
        for entry in entries {
            let path = entry?.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "sock")
            {
                candidates.push(path);
            }
        }
    }
    let mut matching = Vec::new();
    for path in candidates {
        let probe = LocalRequest::Probe {
            session_id: session_id.clone(),
        };
        if let Ok(Ok(BrowserResponse::Value { value })) =
            tokio::time::timeout(Duration::from_secs(1), exchange(&path, &probe)).await
            && value.as_u64().is_some_and(|count| count > 0)
        {
            matching.push(path);
        }
    }
    if status && matching.is_empty() {
        return Ok(browser_status(false, 0));
    }
    ensure!(
        !matching.is_empty(),
        "No connected desktop has a docked browser for this session"
    );
    ensure!(
        matching.len() == 1,
        "Session is connected to multiple desktops; use --daemon <pid>"
    );
    let response = tokio::time::timeout(
        Duration::from_secs(21),
        exchange(
            &matching[0],
            &LocalRequest::Execute {
                session_id,
                command,
            },
        ),
    )
    .await
    .context("Browser bridge timed out")??;
    Ok(if status {
        match response {
            BrowserResponse::Tabs { tabs } => browser_status(true, tabs.len()),
            response => response,
        }
    } else {
        response
    })
}

fn browser_status(bound: bool, tabs: usize) -> BrowserResponse {
    BrowserResponse::Value {
        value: json!({"bound": bound, "tabs": tabs}),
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
    let command = if next == "status" {
        None
    } else {
        Some(match next {
            "navigate" => BrowserCommand::Navigate { url: arg()? },
            "tabs" => BrowserCommand::Tabs,
            "activate" => BrowserCommand::ActivateTab { target_id: arg()? },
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
        install_browser_shim(&home).unwrap();
        assert!(!home.join(".local/bin").exists());
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let path = bin.join("multibot-browser");
        install_browser_shim(&home).unwrap();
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
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn status_reports_missing_unbound_and_bound_browsers() {
        let home = temp_dir("status");
        for daemon in [None, Some(std::process::id())] {
            assert_eq!(
                request_browser(&home, "a".into(), daemon, None)
                    .await
                    .unwrap(),
                browser_status(false, 0)
            );
        }
        let bridge = BrowserBridge::default();
        let (out, mut rx) = mpsc::unbounded_channel();
        let guard = bridge.listen(&home, out).unwrap();
        assert_eq!(
            request_browser(&home, "a".into(), None, None)
                .await
                .unwrap(),
            browser_status(false, 0)
        );
        assert!(rx.try_recv().is_err());
        bridge.handle(ClientRequest::BrowserBind {
            session_id: "a".into(),
            binding_id: "window-a".into(),
        });
        let request = request_browser(&home, "a".into(), None, None);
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
                    }],
                },
            });
        };
        let (response, _) = tokio::join!(request, desktop);
        assert_eq!(
            serde_json::to_value(response.unwrap()).unwrap(),
            json!({"result":"value", "value":{"bound":true,"tabs":1}})
        );
        drop(guard);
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
}
