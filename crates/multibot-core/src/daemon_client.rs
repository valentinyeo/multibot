use crate::daemon_deploy::{
    REMOTE_DAEMON_DIR, REMOTE_DAEMON_SYMLINK, needs_remote_upgrade, remote_versioned_binary_name,
    sha256_prefix_12,
};
use crate::settings::{MultibotSettings, SshHostConfig};
use anyhow::{Context, Result, anyhow, bail};
use flate2::{Compression, write::GzEncoder};
use multibot_proto::{
    AgentKind, ClientRequest, ServerEvent, build_version, decode_line, encode_line,
    normalize_machine_name,
};
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Semaphore, mpsc};

pub const DAEMON_VERSION: &str = match option_env!("MULTIBOT_BUILD_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

pub const MAX_REMOTE_UPGRADE_ATTEMPTS: usize = 1;
pub const HELLO_ACK_TIMEOUT: Duration = Duration::from_secs(10);
/// The server gives the laptop 10 seconds to open the stream, and the SSH login comes before that.
const BRIDGE_HELLO_ACK_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonTarget {
    LocalBinary {
        binary: PathBuf,
        /// Passed to the daemon as `MULTIBOT_PROJECTS_DIR`.
        projects_dir: Option<String>,
    },
    RemoteSsh {
        host: SshHostConfig,
        /// Optional local `multibotd-linux-x86_64` binary to auto-upload if missing or outdated on VPS.
        bundled_linux_binary: Option<PathBuf>,
    },
    /// Another laptop, reached through a server its bridge is connected to. Nothing is deployed
    /// here: the server and the laptop each update their own daemon.
    SshBridge {
        via_host: SshHostConfig,
        machine: String,
    },
}

impl DaemonTarget {
    /// Only servers are asked for their laptops. Asking a laptop too could bridge in a circle.
    fn wants_bridge_machines(&self) -> bool {
        matches!(self, Self::RemoteSsh { .. })
    }

    /// The daemon on this PC, started with the user's local settings.
    pub fn local(binary: PathBuf, settings: &MultibotSettings) -> Self {
        Self::LocalBinary {
            binary,
            projects_dir: settings.local_projects_dir.clone(),
        }
    }
}

pub struct DaemonConnection {
    tx: mpsc::UnboundedSender<ClientRequest>,
    rx: mpsc::UnboundedReceiver<ServerEvent>,
    buffered_events: VecDeque<ServerEvent>,
    _child: Option<Child>,
}

impl DaemonConnection {
    pub async fn connect(target: DaemonTarget) -> Result<Self> {
        let bridge_machines = target.wants_bridge_machines();
        match target {
            DaemonTarget::LocalBinary {
                binary,
                projects_dir,
            } => {
                let child = spawn_local(&binary, projects_dir.as_deref())?;
                Self::from_child(child, bridge_machines)
            }
            DaemonTarget::SshBridge { via_host, machine } => {
                let args = build_ssh_bridge_args(&via_host, &machine)?;
                let mut conn = Self::from_child(spawn_ssh(&via_host, &args)?, bridge_machines)?;
                // Without this wait a laptop that never answers would look connected.
                let (mut events, ack) =
                    wait_for_hello_ack(&mut conn, BRIDGE_HELLO_ACK_TIMEOUT).await?;
                events.push_back(ack);
                conn.buffered_events = events;
                Ok(conn)
            }
            DaemonTarget::RemoteSsh {
                host,
                bundled_linux_binary,
            } => {
                validate_ssh_host(&host)?;
                if let Some(local_bin) = bundled_linux_binary
                    && local_bin.is_file()
                {
                    let bytes = tokio::fs::read(&local_bin).await.with_context(|| {
                        format!("reading bundled daemon {}", local_bin.display())
                    })?;
                    if bytes.is_empty() {
                        bail!("bundled multibotd binary is empty: {}", local_bin.display());
                    }
                    let expected_version = build_version();
                    let expected_hash = sha256_prefix_12(&bytes);
                    let binary_name =
                        remote_versioned_binary_name(expected_version, &expected_hash);
                    validate_remote_binary_name(&binary_name)?;

                    // Pre-check & deploy if missing on VPS
                    ensure_remote_daemon_deployed(&host, &bytes, &binary_name, false).await?;

                    // Connect and auto-upgrade at most once if HelloAck version/hash drifts
                    let host_ref = &host;
                    let bytes_ref = &bytes;
                    let bin_name_ref = &binary_name;
                    connect_with_upgrade_loop(
                        expected_version,
                        &expected_hash,
                        HELLO_ACK_TIMEOUT,
                        || async move {
                            let child = spawn_ssh_daemon(host_ref)?;
                            Self::from_child(child, bridge_machines)
                        },
                        || async move {
                            ensure_remote_daemon_deployed(host_ref, bytes_ref, bin_name_ref, true)
                                .await
                        },
                    )
                    .await
                } else {
                    let child = spawn_ssh_daemon(&host)?;
                    Self::from_child(child, bridge_machines)
                }
            }
        }
    }

    fn from_child(mut child: Child, bridge_machines: bool) -> Result<Self> {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to capture daemon stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("failed to capture daemon stdout"))?;

        let (req_tx, mut req_rx) = mpsc::unbounded_channel::<ClientRequest>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<ServerEvent>();

        tokio::spawn(async move {
            let mut writer = stdin;
            while let Some(req) = req_rx.recv().await {
                let Ok(line) = encode_line(&req) else {
                    continue;
                };
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if writer.flush().await.is_err() {
                    break;
                }
            }
        });

        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                match decode_line::<ServerEvent>(&line) {
                    Ok(ev) => {
                        if ev_tx.send(ev).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = ev_tx.send(ServerEvent::Error {
                            code: "decode_error".into(),
                            message: format!("Failed to parse daemon frame: {err}"),
                        });
                    }
                }
            }
        });

        let conn = Self {
            tx: req_tx,
            rx: ev_rx,
            buffered_events: VecDeque::new(),
            _child: Some(child),
        };
        conn.send(ClientRequest::Hello {
            client_version: build_version().to_string(),
            queue_snapshots: true,
            bridge_machines,
        })?;
        Ok(conn)
    }

    #[cfg(test)]
    fn from_channels_for_test(
        tx: mpsc::UnboundedSender<ClientRequest>,
        rx: mpsc::UnboundedReceiver<ServerEvent>,
    ) -> Self {
        Self {
            tx,
            rx,
            buffered_events: VecDeque::new(),
            _child: None,
        }
    }

    pub fn send(&self, request: ClientRequest) -> Result<()> {
        self.tx
            .send(request)
            .map_err(|_| anyhow!("daemon write channel closed"))
    }

    pub async fn next_event(&mut self) -> Option<ServerEvent> {
        if let Some(ev) = self.buffered_events.pop_front() {
            return Some(ev);
        }
        self.rx.recv().await
    }

    pub fn try_next_event(&mut self) -> Option<ServerEvent> {
        if let Some(ev) = self.buffered_events.pop_front() {
            return Some(ev);
        }
        self.rx.try_recv().ok()
    }

    pub async fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<ServerEvent>> {
        if let Some(ev) = self.buffered_events.pop_front() {
            return Ok(Some(ev));
        }
        tokio::time::timeout(timeout, self.rx.recv())
            .await
            .map_err(|_| anyhow!("timed out waiting for daemon event after {timeout:?}"))
    }

    pub fn request_sender(&self) -> mpsc::UnboundedSender<ClientRequest> {
        self.tx.clone()
    }

    // ---- Slice 1 typed request helpers ----

    pub fn ping(&self, nonce: u64) -> Result<()> {
        self.send(ClientRequest::Ping { nonce })
    }

    pub fn list_sessions(&self, limit: Option<usize>) -> Result<()> {
        self.send(ClientRequest::ListSessions {
            limit,
            include_archived: None,
        })
    }

    pub fn read_history(
        &self,
        session_id: impl Into<String>,
        source_path: impl Into<String>,
        agent: AgentKind,
        tail: Option<usize>,
    ) -> Result<()> {
        self.send(ClientRequest::ReadHistory {
            session_id: session_id.into(),
            source_path: source_path.into(),
            agent,
            tail,
            before_offset: None,
            max_bytes: None,
            known_probe: None,
        })
    }

    pub fn watch_session(
        &self,
        session_id: impl Into<String>,
        source_path: impl Into<String>,
        agent: AgentKind,
    ) -> Result<()> {
        self.send(ClientRequest::WatchSession {
            session_id: session_id.into(),
            source_path: source_path.into(),
            agent,
            skip_initial_history: false,
        })
    }

    pub fn unwatch_session(&self) -> Result<()> {
        self.send(ClientRequest::UnwatchSession { session_id: None })
    }

    pub fn send_prompt(
        &self,
        session_id: impl Into<String>,
        agent: AgentKind,
        cwd: Option<String>,
        text: impl Into<String>,
    ) -> Result<()> {
        self.send(ClientRequest::SendPrompt {
            client_request_id: None,
            session_id: session_id.into(),
            agent,
            cwd,
            text: text.into(),
            options: None,
        })
    }

    // ---- Slice 2 typed request helpers (all 13) ----

    pub fn watch_directory(&self) -> Result<()> {
        self.send(ClientRequest::WatchDirectory)
    }

    pub fn unwatch_directory(&self) -> Result<()> {
        self.send(ClientRequest::UnwatchDirectory)
    }

    pub fn unwatch_session_by_id(&self, session_id: impl Into<String>) -> Result<()> {
        self.send(ClientRequest::UnwatchSession {
            session_id: Some(session_id.into()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn read_history_page(
        &self,
        session_id: impl Into<String>,
        source_path: impl Into<String>,
        agent: AgentKind,
        tail: Option<usize>,
        before_offset: Option<u64>,
        max_bytes: Option<usize>,
        known_probe: Option<String>,
    ) -> Result<()> {
        self.send(ClientRequest::ReadHistory {
            session_id: session_id.into(),
            source_path: source_path.into(),
            agent,
            tail,
            before_offset,
            max_bytes,
            known_probe,
        })
    }

    pub fn interrupt_session(&self, session_id: impl Into<String>, agent: AgentKind) -> Result<()> {
        self.send(ClientRequest::InterruptSession {
            session_id: session_id.into(),
            agent,
        })
    }

    pub fn steer_session(
        &self,
        session_id: impl Into<String>,
        agent: AgentKind,
        cwd: Option<String>,
        text: impl Into<String>,
    ) -> Result<()> {
        self.send(ClientRequest::SteerSession {
            session_id: session_id.into(),
            agent,
            cwd,
            text: text.into(),
            options: None,
        })
    }

    pub fn cancel_queued_prompt(
        &self,
        session_id: impl Into<String>,
        message_id: impl Into<String>,
    ) -> Result<()> {
        self.send(ClientRequest::CancelQueuedPrompt {
            session_id: session_id.into(),
            message_id: message_id.into(),
        })
    }

    pub fn spawn_session(
        &self,
        agent: AgentKind,
        cwd: impl Into<String>,
        title: Option<String>,
        initial_prompt: Option<String>,
    ) -> Result<()> {
        self.send(ClientRequest::SpawnSession {
            agent,
            cwd: cwd.into(),
            title,
            initial_prompt,
            options: None,
        })
    }

    pub fn rename_session(
        &self,
        session_id: impl Into<String>,
        agent: AgentKind,
        source_path: impl Into<String>,
        title: impl Into<String>,
    ) -> Result<()> {
        self.send(ClientRequest::RenameSession {
            session_id: session_id.into(),
            agent,
            source_path: source_path.into(),
            title: title.into(),
        })
    }

    pub fn archive_session(
        &self,
        session_id: impl Into<String>,
        agent: AgentKind,
        source_path: impl Into<String>,
        kill_process: bool,
    ) -> Result<()> {
        self.send(ClientRequest::ArchiveSession {
            session_id: session_id.into(),
            agent,
            source_path: source_path.into(),
            kill_process,
        })
    }

    pub fn unarchive_session(&self, session_id: impl Into<String>) -> Result<()> {
        self.send(ClientRequest::UnarchiveSession {
            session_id: session_id.into(),
        })
    }

    pub fn search_history(
        &self,
        request_id: impl Into<String>,
        session_id: impl Into<String>,
        source_path: impl Into<String>,
        agent: AgentKind,
        query: impl Into<String>,
    ) -> Result<()> {
        self.send(ClientRequest::SearchHistory {
            request_id: request_id.into(),
            session_id: session_id.into(),
            source_path: source_path.into(),
            agent,
            query: query.into(),
        })
    }

    pub fn list_commands(&self, agent: AgentKind, cwd: Option<String>) -> Result<()> {
        self.send(ClientRequest::ListCommands { agent, cwd })
    }
}

/// Discovers bundled `multibotd-linux-x86_64` via `MULTIBOT_BUNDLED_DAEMON` env override
/// (if non-empty and an existing file) or beside `std::env::current_exe()`.
pub fn discover_bundled_linux_daemon() -> Option<PathBuf> {
    if let Some(env_val) = std::env::var_os("MULTIBOT_BUNDLED_DAEMON")
        && !env_val.is_empty()
    {
        let p = PathBuf::from(env_val);
        if p.is_file() {
            return Some(p);
        }
    }
    let beside = std::env::current_exe()
        .ok()?
        .parent()?
        .join("multibotd-linux-x86_64");
    beside.is_file().then_some(beside)
}

/// Strictly validates a versioned remote daemon filename (`multibotd-<ver>-<sha12>`)
/// to prevent shell injection or path traversal when interpolated into remote `/bin/sh`.
pub fn validate_remote_binary_name(name: &str) -> Result<()> {
    if !name.starts_with("multibotd-") {
        bail!("remote binary name must start with 'multibotd-': {name:?}");
    }
    if name.len() <= "multibotd-".len() || name.len() > 128 {
        bail!("remote binary name has invalid length: {}", name.len());
    }
    if name.contains("..") {
        bail!("remote binary name must not contain '..': {name:?}");
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        bail!("remote binary name contains disallowed characters: {name:?}");
    }
    Ok(())
}

/// Strictly validates SSH host configuration to prevent option injection (e.g. `-oProxyCommand=...`),
/// user/URI override (`root@host`, `ssh://...`), and shell metacharacter injection.
pub fn validate_ssh_host(host: &SshHostConfig) -> Result<()> {
    if host.port == 0 {
        bail!("SSH port must be > 0");
    }
    if host.hostname.chars().any(char::is_control) {
        bail!(
            "SSH hostname contains control characters: {:?}",
            host.hostname
        );
    }
    if host.user.chars().any(char::is_control) {
        bail!("SSH user contains control characters: {:?}", host.user);
    }
    let hostname = host.hostname.trim();
    if hostname.is_empty() {
        bail!("SSH hostname cannot be empty");
    }
    if hostname.starts_with('-') {
        bail!("SSH hostname must not start with '-': {hostname:?}");
    }
    if hostname.contains('@') || hostname.contains("://") {
        bail!("SSH hostname must not contain '@' or URI scheme: {hostname:?}");
    }
    if !hostname
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']'))
    {
        bail!("SSH hostname contains disallowed characters: {hostname:?}");
    }
    let user = host.user.trim();
    if !user.is_empty() {
        if user.starts_with('-') {
            bail!("SSH user must not start with '-': {user:?}");
        }
        if !user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            bail!("SSH user contains disallowed characters: {user:?}");
        }
    }
    host.validated_identity_file()?;
    Ok(())
}

fn remote_dir_expr() -> String {
    REMOTE_DAEMON_DIR.replacen('~', "$HOME", 1)
}

fn remote_symlink_expr() -> String {
    REMOTE_DAEMON_SYMLINK.replacen('~', "$HOME", 1)
}

pub fn build_remote_check_command(binary_name: &str) -> Result<String> {
    validate_remote_binary_name(binary_name)?;
    let symlink = remote_symlink_expr();
    Ok(format!(r#"test -f "{symlink}" && test -x "{symlink}""#))
}

pub fn build_remote_install_command(binary_name: &str, expected_bytes: usize) -> Result<String> {
    build_remote_install_command_inner(binary_name, expected_bytes, true)
}

/// Builds a POSIX `sh` command for a gzip-compressed daemon upload on stdin.
pub fn build_remote_gzip_install_command(
    binary_name: &str,
    expected_bytes: usize,
) -> Result<String> {
    build_remote_gzip_install_command_inner(binary_name, expected_bytes, true)
}

fn build_remote_install_command_inner(
    binary_name: &str,
    expected_bytes: usize,
    force_upload: bool,
) -> Result<String> {
    build_remote_install_command_with(
        binary_name,
        expected_bytes,
        force_upload,
        r#"cat > "$tmp""#,
    )
}

fn build_remote_gzip_install_command_inner(
    binary_name: &str,
    expected_bytes: usize,
    force_upload: bool,
) -> Result<String> {
    build_remote_install_command_with(
        binary_name,
        expected_bytes,
        force_upload,
        r#"gzip -dc > "$tmp""#,
    )
}

fn build_remote_install_command_with(
    binary_name: &str,
    expected_bytes: usize,
    force_upload: bool,
    stream_into_tmp: &str,
) -> Result<String> {
    validate_remote_binary_name(binary_name)?;
    if expected_bytes == 0 {
        bail!("expected_bytes must be > 0");
    }
    let dir = remote_dir_expr();
    let symlink = remote_symlink_expr();
    let activate = format!(r#"ln -sfn "{dir}/{binary_name}" "{symlink}""#);
    let activate = if force_upload {
        activate
    } else {
        // Another client may have bootstrapped while this upload was in flight.
        format!(r#"if [ ! -x "{symlink}" ]; then {activate}; fi"#)
    };
    Ok(format!(
        r#"umask 077 && mkdir -p "{dir}" && tmp="{dir}/{binary_name}.tmp.$$" && trap 'rm -f "$tmp"' EXIT INT TERM HUP && {stream_into_tmp} && [ "$(wc -c < "$tmp")" -eq {expected_bytes} ] && chmod +x "$tmp" && mv -f "$tmp" "{dir}/{binary_name}" && {activate} && trap - EXIT INT TERM HUP"#
    ))
}

/// Gzip-compresses the bundled `multibotd` payload for faster uploads over slow SSH links.
pub fn compress_daemon_bytes_gzip(bytes: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write as _;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(bytes)
        .context("gzip-compressing daemon upload")?;
    encoder
        .finish()
        .context("finishing gzip-compressed daemon upload")
}

pub fn build_remote_launch_command() -> &'static str {
    r#""$HOME/.multibot/multibotd" --stdio"#
}

/// The normalized machine name, if it is safe to put in a remote shell command. The name comes
/// from another computer, so only letters, digits, `-` and `_` pass.
pub fn validate_bridge_machine_name(machine: &str) -> Result<String> {
    let name = normalize_machine_name(machine);
    if name.is_empty() || name.len() > 128 {
        bail!("machine name has invalid length: {}", name.len());
    }
    if name.starts_with('-') {
        bail!("machine name must not start with '-': {name:?}");
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        bail!("machine name contains disallowed characters: {name:?}");
    }
    Ok(name)
}

/// Builds the remote command that talks to the daemon on `machine` through the server's hub.
pub fn build_remote_bridge_command(machine: &str) -> Result<String> {
    let safe_machine = validate_bridge_machine_name(machine)?;
    Ok(format!(
        r#""$HOME/.multibot/multibotd" --bridge-stdio {safe_machine}"#
    ))
}

/// Returns `true` when `event` is `ServerEvent::HelloAck` and `daemon_deploy::needs_remote_upgrade`
/// requests an upgrade against `(expected_version, expected_hash)`, preserving newer daemons.
pub fn hello_ack_needs_upgrade(
    event: &ServerEvent,
    expected_version: &str,
    expected_hash: &str,
) -> bool {
    match event {
        ServerEvent::HelloAck {
            daemon_version,
            binary_hash,
            ..
        } => needs_remote_upgrade(daemon_version, binary_hash, expected_version, expected_hash),
        _ => false,
    }
}

/// Waits for the daemon's `HelloAck` and returns it with the events that came before it.
async fn wait_for_hello_ack(
    conn: &mut DaemonConnection,
    ack_timeout: Duration,
) -> Result<(VecDeque<ServerEvent>, ServerEvent)> {
    let mut pre_events = VecDeque::new();
    let deadline = tokio::time::Instant::now() + ack_timeout;
    loop {
        match tokio::time::timeout_at(deadline, conn.rx.recv()).await {
            Ok(Some(ev @ ServerEvent::HelloAck { .. })) => return Ok((pre_events, ev)),
            Ok(Some(ev)) => pre_events.push_back(ev),
            result => {
                let reason = if result.is_err() {
                    "Timed out waiting for daemon HelloAck"
                } else {
                    "Daemon connection closed before HelloAck"
                };
                let details = pre_events
                    .iter()
                    .filter_map(|ev| match ev {
                        ServerEvent::Error { code, message } => Some(format!("{code}: {message}")),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                if details.is_empty() {
                    bail!("{reason}");
                }
                bail!("{reason}: {}", details.join("; "));
            }
        }
    }
}

/// Performs initial handshake and bounded 1-shot remote upgrade if the remote `HelloAck`
/// reports an outdated `daemon_version` or mismatched `binary_hash`.
/// Always re-buffers the accepted `HelloAck` (and any prior events) into `conn.buffered_events`
/// so callers calling `next_event()` / `try_next_event()` still receive `HelloAck` first.
async fn connect_with_upgrade_loop<FConnect, FDeploy, FutConnect, FutDeploy>(
    expected_version: &str,
    expected_hash: &str,
    ack_timeout: Duration,
    mut connect_once: FConnect,
    mut force_redeploy: FDeploy,
) -> Result<DaemonConnection>
where
    FConnect: FnMut() -> FutConnect,
    FutConnect: Future<Output = Result<DaemonConnection>>,
    FDeploy: FnMut() -> FutDeploy,
    FutDeploy: Future<Output = Result<()>>,
{
    let mut attempt = 0usize;
    loop {
        let mut conn = connect_once().await?;
        let (mut pre_events, ack) = wait_for_hello_ack(&mut conn, ack_timeout).await?;

        if attempt < MAX_REMOTE_UPGRADE_ATTEMPTS
            && hello_ack_needs_upgrade(&ack, expected_version, expected_hash)
        {
            // Drop old connection (kills SSH child) and force atomic upload once.
            drop(conn);
            force_redeploy().await?;
            attempt += 1;
            continue;
        }

        // Re-buffer pre_events + accepted HelloAck so callers still receive HelloAck cleanly.
        pre_events.push_back(ack);
        conn.buffered_events = pre_events;
        return Ok(conn);
    }
}

fn apply_no_window(#[allow(unused_variables)] cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn spawn_local(path: &Path, projects_dir: Option<&str>) -> Result<Child> {
    local_daemon_command(path, projects_dir)
        .spawn()
        .with_context(|| format!("spawning local multibotd at {}", path.display()))
}

fn local_daemon_command(path: &Path, projects_dir: Option<&str>) -> Command {
    let mut cmd = Command::new(path);
    cmd.arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match projects_dir {
        Some(dir) => cmd.env("MULTIBOT_PROJECTS_DIR", dir),
        None => cmd.env_remove("MULTIBOT_PROJECTS_DIR"),
    };
    apply_no_window(&mut cmd);
    cmd
}

/// Raw stderr bytes kept from an SSH child before summarizing it for an error message.
const MAX_SSH_STDERR_SUMMARY_BYTES: usize = 4096;
/// Maximum characters in the single-line SSH stderr summary attached to errors.
const MAX_SSH_STDERR_SUMMARY_CHARS: usize = 240;

/// Collapses OpenSSH stderr into one trimmed, bounded line joined with `" | "`.
fn format_ssh_stderr_summary(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut summary = String::new();
    for raw_line in text.split('\n') {
        let line: String = raw_line.chars().filter(|ch| !ch.is_control()).collect();
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !summary.is_empty() {
            summary.push_str(" | ");
        }
        summary.push_str(line);
    }
    if summary.chars().count() > MAX_SSH_STDERR_SUMMARY_CHARS {
        let mut truncated: String = summary
            .chars()
            .take(MAX_SSH_STDERR_SUMMARY_CHARS - 3)
            .collect();
        truncated.push_str("...");
        return truncated;
    }
    summary
}

/// Builds the `ssh` argv for launching the remote `multibotd --stdio` process.
/// Appends `-o IdentitiesOnly=yes -i <identity_file>` before `--` when configured and valid
/// (never shell-interpolated).
pub fn build_ssh_daemon_args(host: &SshHostConfig) -> Result<Vec<String>> {
    build_ssh_session_args(host, build_remote_launch_command().to_string())
}

/// Builds the `ssh` argv for a session with the daemon on `machine`, through `via_host`.
pub fn build_ssh_bridge_args(via_host: &SshHostConfig, machine: &str) -> Result<Vec<String>> {
    build_ssh_session_args(via_host, build_remote_bridge_command(machine)?)
}

fn build_ssh_session_args(host: &SshHostConfig, remote_cmd: String) -> Result<Vec<String>> {
    validate_ssh_host(host)?;
    let mut args = vec![
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=5".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=2".to_string(),
    ];
    host.push_ssh_identity_args(&mut args)?;
    args.push("-p".to_string());
    args.push(host.port.to_string());
    args.push("--".to_string());
    args.push(host.ssh_target());
    args.push(remote_cmd);
    Ok(args)
}

/// Builds the `ssh` argv for one-shot remote `multibotd` probe/check or atomic upload commands.
/// Appends `-o IdentitiesOnly=yes -i <identity_file>` before `--` when configured and valid
/// (never shell-interpolated).
pub fn build_ssh_exec_args(host: &SshHostConfig, remote_cmd: &str) -> Result<Vec<String>> {
    validate_ssh_host(host)?;
    let mut args = vec![
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-o".to_string(),
        "ConnectTimeout=10".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=10".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
    ];
    host.push_ssh_identity_args(&mut args)?;
    args.push("-p".to_string());
    args.push(host.port.to_string());
    args.push("--".to_string());
    args.push(host.ssh_target());
    args.push(remote_cmd.to_string());
    Ok(args)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn resolve_ssh_program_with(
    default_name: &str,
    exe_name: &str,
    path_var: Option<&std::ffi::OsStr>,
    fallback_candidates: &[PathBuf],
) -> std::ffi::OsString {
    if let Some(paths) = path_var
        && std::env::split_paths(paths).any(|dir| dir.join(exe_name).is_file())
    {
        return std::ffi::OsString::from(default_name);
    }
    for candidate in fallback_candidates {
        if candidate.is_file() {
            return candidate.as_os_str().to_os_string();
        }
    }
    std::ffi::OsString::from(default_name)
}

/// Resolves the OpenSSH client binary, falling back to standard Windows install locations
/// when `PATH` omits `OpenSSH` (for example when Explorer drops an oversized User `PATH`).
pub fn resolve_ssh_program(default_name: &str) -> std::ffi::OsString {
    #[cfg(windows)]
    {
        let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let candidates = [
            PathBuf::from(system_root).join("System32\\OpenSSH\\ssh.exe"),
            PathBuf::from(r"C:\Program Files\Git\usr\bin\ssh.exe"),
        ];
        resolve_ssh_program_with(
            default_name,
            "ssh.exe",
            std::env::var_os("PATH").as_deref(),
            &candidates,
        )
    }
    #[cfg(not(windows))]
    {
        std::ffi::OsString::from(default_name)
    }
}

fn spawn_ssh_daemon(host: &SshHostConfig) -> Result<Child> {
    spawn_ssh(host, &build_ssh_daemon_args(host)?)
}

fn spawn_ssh(host: &SshHostConfig, args: &[String]) -> Result<Child> {
    let mut cmd = Command::new(resolve_ssh_program("ssh"));
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    apply_no_window(&mut cmd);
    cmd.spawn()
        .with_context(|| format!("spawning ssh multibotd on {}", host.ssh_target()))
}

const DAEMON_UPLOAD_CHUNK_SIZE: usize = 64 * 1024;
const DAEMON_UPLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(45);

static REMOTE_DAEMON_UPLOAD_SEMAPHORE: OnceLock<std::sync::Arc<Semaphore>> = OnceLock::new();

fn remote_daemon_upload_semaphore() -> std::sync::Arc<Semaphore> {
    std::sync::Arc::clone(
        REMOTE_DAEMON_UPLOAD_SEMAPHORE.get_or_init(|| std::sync::Arc::new(Semaphore::new(1))),
    )
}

/// Writes `payload` in chunks, resetting the stall deadline after every completed chunk.
/// Steady progress on a slow uplink runs to completion; a connection that accepts no bytes
/// for `stall_timeout` aborts cleanly.
async fn write_all_with_stall_timeout<W>(
    writer: &mut W,
    payload: &[u8],
    chunk_size: usize,
    stall_timeout: Duration,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    if chunk_size == 0 {
        bail!("upload chunk size must be > 0");
    }
    for chunk in payload.chunks(chunk_size) {
        tokio::time::timeout(stall_timeout, writer.write_all(chunk))
            .await
            .map_err(|_| anyhow!("daemon upload stalled for {stall_timeout:?}"))?
            .context("writing daemon upload chunk")?;
    }
    tokio::time::timeout(stall_timeout, writer.shutdown())
        .await
        .map_err(|_| anyhow!("daemon upload stalled while closing stdin for {stall_timeout:?}"))?
        .context("closing daemon upload")?;
    Ok(())
}

async fn remote_daemon_present(host: &SshHostConfig, binary_name: &str) -> Result<bool> {
    let check_cmd = build_remote_check_command(binary_name)?;
    let check_args = build_ssh_exec_args(host, &check_cmd)?;
    let mut cmd = Command::new(resolve_ssh_program("ssh"));
    cmd.args(&check_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    apply_no_window(&mut cmd);
    let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .context("Timed out checking remote daemon")?
        .context("checking remote daemon via ssh")?;
    let status = output.status;
    if status.success() {
        return Ok(true);
    }
    if status.code() == Some(1) {
        return Ok(false);
    }
    let detail = format_ssh_stderr_summary(&output.stderr);
    if detail.is_empty() {
        bail!("Remote daemon check failed: {status}");
    }
    bail!("Remote daemon check failed ({status}): {detail}");
}

struct RemoteUploadOutcome {
    status: std::process::ExitStatus,
    stderr: Vec<u8>,
    write_error: Option<String>,
}

async fn upload_daemon_payload(
    host: &SshHostConfig,
    payload: &[u8],
    install_cmd: &str,
) -> Result<RemoteUploadOutcome> {
    let install_args = build_ssh_exec_args(host, install_cmd)?;
    let mut cmd = Command::new(resolve_ssh_program("ssh"));
    cmd.args(&install_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    apply_no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning ssh upload for multibotd on {}", host.ssh_target()))?;

    let write_res = match child.stdin.take() {
        Some(mut stdin) => {
            write_all_with_stall_timeout(
                &mut stdin,
                payload,
                DAEMON_UPLOAD_CHUNK_SIZE,
                DAEMON_UPLOAD_STALL_TIMEOUT,
            )
            .await
        }
        None => Err(anyhow!("missing ssh upload stdin")),
    };
    let write_error = write_res.err().map(|err| format!("{err:#}"));
    if let Some(err) = &write_error
        && err.contains("stalled")
    {
        let _ = child.kill().await;
        bail!("{err}");
    }

    // Wait for the remote command even after a stdin error: a host without gzip exits 127
    // immediately, which closes local stdin and lets us fall back to an uncompressed upload.
    let stderr_handle = child.stderr.take();
    let wait_result = tokio::time::timeout(DAEMON_UPLOAD_STALL_TIMEOUT, async {
        use tokio::io::AsyncReadExt as _;
        let stderr_fut = async {
            match stderr_handle {
                Some(mut stderr) => {
                    let mut captured = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        match stderr.read(&mut chunk).await {
                            Ok(0) => break,
                            Ok(n) => {
                                let room = MAX_SSH_STDERR_SUMMARY_BYTES - captured.len();
                                if room > 0 {
                                    captured.extend_from_slice(&chunk[..n.min(room)]);
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    captured
                }
                None => Vec::new(),
            }
        };
        let status_fut = async { child.wait().await.context("waiting for daemon upload") };
        let (stderr, status_res) = tokio::join!(stderr_fut, status_fut);
        let status = status_res?;
        Ok::<RemoteUploadOutcome, anyhow::Error>(RemoteUploadOutcome {
            status,
            stderr,
            write_error: None,
        })
    })
    .await;
    match wait_result {
        Ok(result) => result.map(|mut outcome| {
            outcome.write_error = write_error;
            outcome
        }),
        Err(_) => {
            let _ = child.kill().await;
            if let Some(err) = write_error {
                bail!("{err}; timed out waiting for remote daemon upload to finish");
            }
            bail!("Timed out waiting for remote daemon upload to finish");
        }
    }
}

/// Atomically deploys `multibotd-<version>-<sha12>` to `$HOME/.multibot/` on the remote VPS.
async fn ensure_remote_daemon_deployed(
    host: &SshHostConfig,
    bytes: &[u8],
    binary_name: &str,
    force_upload: bool,
) -> Result<()> {
    validate_ssh_host(host)?;
    validate_remote_binary_name(binary_name)?;

    if !force_upload && remote_daemon_present(host, binary_name).await? {
        return Ok(());
    }

    // Serialize actual uploads across hosts so slow uplinks are not split several ways.
    let _permit = remote_daemon_upload_semaphore()
        .acquire_owned()
        .await
        .context("acquiring remote daemon upload semaphore")?;

    // Another client may have uploaded the same binary while we waited for the permit.
    if !force_upload && remote_daemon_present(host, binary_name).await? {
        return Ok(());
    }

    let compressed = compress_daemon_bytes_gzip(bytes)?;
    let gzip_cmd = build_remote_gzip_install_command_inner(binary_name, bytes.len(), force_upload)?;
    let outcome = upload_daemon_payload(host, &compressed, &gzip_cmd).await?;
    if outcome.status.success() && outcome.write_error.is_none() {
        return Ok(());
    }

    let detail = format_ssh_stderr_summary(&outcome.stderr);
    let gzip_missing = outcome.status.code() == Some(127)
        || detail.contains("gzip: not found")
        || detail.contains("gzip: command not found");
    if gzip_missing {
        let raw_cmd = build_remote_install_command_inner(binary_name, bytes.len(), force_upload)?;
        let raw_outcome = upload_daemon_payload(host, bytes, &raw_cmd).await?;
        if raw_outcome.status.success() && raw_outcome.write_error.is_none() {
            return Ok(());
        }
        let raw_detail = format_ssh_stderr_summary(&raw_outcome.stderr);
        let failure_detail = match raw_outcome.write_error {
            Some(err) if raw_detail.is_empty() => err,
            Some(err) => format!("{raw_detail} ({err})"),
            None => raw_detail,
        };
        if failure_detail.is_empty() {
            bail!("failed to deploy {binary_name} to {}", host.ssh_target());
        }
        bail!(
            "failed to deploy {binary_name} to {}: {failure_detail}",
            host.ssh_target()
        );
    }

    if let Some(err) = outcome.write_error {
        if detail.is_empty() {
            bail!(
                "failed to deploy {binary_name} to {}: {err}",
                host.ssh_target()
            );
        }
        bail!(
            "failed to deploy {binary_name} to {}: {err}: {detail}",
            host.ssh_target()
        );
    }

    if detail.is_empty() {
        bail!("failed to deploy {binary_name} to {}", host.ssh_target());
    }
    bail!(
        "failed to deploy {binary_name} to {}: {detail}",
        host.ssh_target()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[cfg(unix)]
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(unix)]
    static CLIENT_TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    #[cfg(unix)]
    fn temp_dir(tag: &str) -> PathBuf {
        let n = CLIENT_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "multibot-core-client-{tag}-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn local_daemon_receives_the_projects_folder_only_when_set() {
        for dir in [Some("~/Documents/GitHub"), None] {
            let command = local_daemon_command(Path::new("multibotd"), dir);
            let value = command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == "MULTIBOT_PROJECTS_DIR")
                .map(|(_, value)| value);
            // `Some(None)` is an explicit removal of an inherited variable.
            assert_eq!(value, Some(dir.map(std::ffi::OsStr::new)));
        }
    }

    #[test]
    fn validate_remote_binary_name_accepts_canonical_and_rejects_injection() {
        assert!(validate_remote_binary_name("multibotd-0.1.0-2cf24dba5fb0").is_ok());
        assert!(validate_remote_binary_name("multibotd-0.1.42-abcdef012345").is_ok());

        for bad in [
            "",
            "multibotd-",
            "../evil",
            "multibotd-0.1.0;rm -rf /",
            "multibotd-0.1.0$(id)",
            "multibotd-0.1.0\nid",
            "multibotd-0.1.0/sub",
            "multibotd-0.1.0..abc",
            "other-0.1.0-abc",
            &format!("multibotd-{}", "a".repeat(130)),
        ] {
            assert!(
                validate_remote_binary_name(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn validate_ssh_host_rejects_option_injection_and_bad_port() {
        let valid = SshHostConfig {
            name: "prod".into(),
            user: "ubuntu".into(),
            hostname: "10.0.0.1".into(),
            port: 22,
            identity_file: None,
        };
        assert!(validate_ssh_host(&valid).is_ok());

        let valid_empty_user = SshHostConfig {
            user: String::new(),
            ..valid.clone()
        };
        assert!(validate_ssh_host(&valid_empty_user).is_ok());

        let valid_ipv6 = SshHostConfig {
            hostname: "[2001:db8::1]".into(),
            user: "deploy_user-1.0".into(),
            ..valid.clone()
        };
        assert!(validate_ssh_host(&valid_ipv6).is_ok());

        let valid_with_key = SshHostConfig {
            identity_file: Some("C:/Users/Example User/ZigShell/ssh-key/multibot_ed25519".into()),
            ..valid.clone()
        };
        assert!(validate_ssh_host(&valid_with_key).is_ok());

        let bad_cases = [
            SshHostConfig {
                port: 0,
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "-oProxyCommand=evil".into(),
                ..valid.clone()
            },
            SshHostConfig {
                user: "-oFoo".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "host name".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "host\nid".into(),
                ..valid.clone()
            },
            SshHostConfig {
                user: "alice@bob".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "root@victim.com".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "ssh://attacker@host:9999".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "host;id".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "host$(id)".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "host`id`".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "host|cat".into(),
                ..valid.clone()
            },
            SshHostConfig {
                hostname: "host&id".into(),
                ..valid.clone()
            },
            SshHostConfig {
                user: "user'bad".into(),
                ..valid.clone()
            },
            SshHostConfig {
                user: "user;id".into(),
                ..valid.clone()
            },
            SshHostConfig {
                identity_file: Some("".into()),
                ..valid.clone()
            },
            SshHostConfig {
                identity_file: Some("   ".into()),
                ..valid.clone()
            },
            SshHostConfig {
                identity_file: Some("-oProxyCommand=evil".into()),
                ..valid.clone()
            },
            SshHostConfig {
                identity_file: Some("/key\nProxyCommand=id".into()),
                ..valid.clone()
            },
            SshHostConfig {
                identity_file: Some("/key\rfoo".into()),
                ..valid.clone()
            },
            SshHostConfig {
                identity_file: Some("/key\0foo".into()),
                ..valid.clone()
            },
            SshHostConfig {
                identity_file: Some("/key\tfoo".into()),
                ..valid.clone()
            },
        ];
        for host in bad_cases {
            assert!(
                validate_ssh_host(&host).is_err(),
                "expected rejection for {host:?}"
            );
        }
    }

    #[test]
    fn ssh_argv_includes_identity_file_before_double_dash_and_omits_when_none() {
        let base = SshHostConfig {
            name: "prod".into(),
            user: "ubuntu".into(),
            hostname: "10.0.0.1".into(),
            port: 2222,
            identity_file: None,
        };

        let daemon_none = build_ssh_daemon_args(&base).unwrap();
        let exec_none = build_ssh_exec_args(&base, "true").unwrap();
        assert!(!daemon_none.contains(&"-i".to_string()));
        assert!(!daemon_none.contains(&"IdentitiesOnly=yes".to_string()));
        assert!(!exec_none.contains(&"-i".to_string()));
        assert!(!exec_none.contains(&"IdentitiesOnly=yes".to_string()));
        assert!(
            exec_none
                .windows(2)
                .any(|args| args == ["-o", "ConnectTimeout=10"])
        );
        assert!(
            exec_none
                .windows(2)
                .any(|args| args == ["-o", "ServerAliveInterval=10"]),
            "{exec_none:?}"
        );
        assert!(
            exec_none
                .windows(2)
                .any(|args| args == ["-o", "ServerAliveCountMax=3"]),
            "{exec_none:?}"
        );
        for args in [&daemon_none, &exec_none] {
            let accept_new_pos = args
                .windows(2)
                .position(|pair| pair == ["-o", "StrictHostKeyChecking=accept-new"])
                .expect("expected -o StrictHostKeyChecking=accept-new");
            let dd_pos = args
                .iter()
                .position(|a| a == "--")
                .expect("expected -- delimiter");
            assert!(
                accept_new_pos < dd_pos,
                "StrictHostKeyChecking=accept-new must appear before --: {args:?}"
            );
        }

        // 5s interval x 2 misses = a dead socket is detected in 10s, not 45s.
        assert!(
            daemon_none
                .windows(2)
                .any(|args| args == ["-o", "ServerAliveInterval=5"]),
            "{daemon_none:?}"
        );
        assert!(
            daemon_none
                .windows(2)
                .any(|args| args == ["-o", "ServerAliveCountMax=2"]),
            "{daemon_none:?}"
        );

        let with_key = SshHostConfig {
            identity_file: Some(
                "  C:/Users/Example User/ZigShell/ssh-key/multibot_ed25519  ".into(),
            ),
            ..base.clone()
        };
        for args in [
            build_ssh_daemon_args(&with_key).unwrap(),
            build_ssh_exec_args(&with_key, "true").unwrap(),
        ] {
            let i_pos = args
                .iter()
                .position(|a| a == "-i")
                .expect("expected -i flag");
            assert_eq!(args[i_pos - 2..i_pos], ["-o", "IdentitiesOnly=yes"]);
            let dd_pos = args
                .iter()
                .position(|a| a == "--")
                .expect("expected -- delimiter");
            assert!(
                i_pos + 1 < dd_pos,
                "-i <path> must appear before --: {args:?}"
            );
            assert_eq!(
                args[i_pos + 1],
                "C:/Users/Example User/ZigShell/ssh-key/multibot_ed25519"
            );
        }

        for bad in ["-oProxyCommand=id", "/k\nbad", "/k\0bad", ""] {
            let host = SshHostConfig {
                identity_file: Some(bad.into()),
                ..base.clone()
            };
            assert!(build_ssh_daemon_args(&host).is_err());
            assert!(build_ssh_exec_args(&host, "true").is_err());
        }
    }

    #[test]
    fn bridge_argv_differs_from_the_server_argv_only_in_the_remote_command() {
        let via_host = SshHostConfig {
            name: "VPS Contabo".into(),
            user: "ubuntu".into(),
            hostname: "10.0.0.1".into(),
            port: 2222,
            identity_file: Some("C:/Users/Example User/key".into()),
        };
        let mut expected = build_ssh_daemon_args(&via_host).unwrap();
        *expected.last_mut().unwrap() =
            r#""$HOME/.multibot/multibotd" --bridge-stdio valp1gen7"#.into();
        for machine in ["valp1gen7", " VALP1GEN7\r\n"] {
            assert_eq!(build_ssh_bridge_args(&via_host, machine).unwrap(), expected);
        }

        let bad_host = SshHostConfig {
            hostname: "-oProxyCommand=id".into(),
            ..via_host
        };
        assert!(build_ssh_bridge_args(&bad_host, "valp1gen7").is_err());
    }

    #[test]
    fn bridge_machine_names_cannot_carry_shell_syntax() {
        assert_eq!(
            build_remote_bridge_command("Val-X13s_2").unwrap(),
            r#""$HOME/.multibot/multibotd" --bridge-stdio val-x13s_2"#
        );
        for bad in [
            "",
            "  ",
            "--hub",
            "a b",
            "a;id",
            "a$(id)",
            "a`id`",
            "a|id",
            "a&id",
            "a\nid",
            "a\0",
            "../a",
            "a'b",
            "a\"b",
            "l\u{e4}ptop",
        ] {
            assert!(build_remote_bridge_command(bad).is_err(), "{bad:?}");
        }
        assert!(build_remote_bridge_command(&"a".repeat(129)).is_err());
    }

    #[test]
    fn only_servers_are_asked_for_their_laptops() {
        let host = SshHostConfig {
            name: "vps".into(),
            user: "ubuntu".into(),
            hostname: "10.0.0.1".into(),
            port: 22,
            identity_file: None,
        };
        let server = DaemonTarget::RemoteSsh {
            host: host.clone(),
            bundled_linux_binary: None,
        };
        let laptop = DaemonTarget::SshBridge {
            via_host: host,
            machine: "valp1gen7".into(),
        };
        let local = DaemonTarget::local("/multibotd".into(), &MultibotSettings::default());
        assert!(server.wants_bridge_machines());
        assert!(!laptop.wants_bridge_machines());
        assert!(!local.wants_bridge_machines());
    }

    #[test]
    fn format_ssh_stderr_summary_cleans_and_truncates() {
        let multi = b"Warning: Permanently added '10.0.0.1' (ED25519) to the list of known hosts.\r\nPermission denied (publickey).\n\n";
        assert_eq!(
            format_ssh_stderr_summary(multi),
            "Warning: Permanently added '10.0.0.1' (ED25519) to the list of known hosts. | Permission denied (publickey)."
        );
        assert_eq!(format_ssh_stderr_summary(b"  \r\n\t\n"), "");
        assert_eq!(
            format_ssh_stderr_summary(b"ssh: no route\x07 to host\n"),
            "ssh: no route to host"
        );

        let huge = "Host key verification failed ".repeat(40);
        let summary = format_ssh_stderr_summary(huge.as_bytes());
        assert_eq!(summary.chars().count(), MAX_SSH_STDERR_SUMMARY_CHARS);
        assert!(summary.ends_with("..."));
        assert!(!summary.contains('\n'));
    }

    #[test]
    fn gzip_compress_round_trips_and_shrinks_daemon_payload() {
        let mut payload = Vec::new();
        for i in 0..64u32 * 1024 {
            payload.extend_from_slice(b"\x7fELF\x02\x01\x01\x00");
            payload.push((i % 16) as u8);
        }
        let compressed = compress_daemon_bytes_gzip(&payload).unwrap();
        assert!(compressed.starts_with(&[0x1f, 0x8b]));
        assert!(
            compressed.len() < payload.len() / 2,
            "expected gzip to shrink payload: {} -> {}",
            payload.len(),
            compressed.len()
        );
        use std::io::Read as _;
        let mut decoder = flate2::read::GzDecoder::new(compressed.as_slice());
        let mut round_trip = Vec::new();
        decoder.read_to_end(&mut round_trip).unwrap();
        assert_eq!(round_trip, payload);
    }

    #[test]
    fn remote_gzip_install_command_streams_gzip_and_verifies_uncompressed_size() {
        let name = "multibotd-0.1.780-abcdef012345";
        let expected = 987_654;
        let cmd = build_remote_gzip_install_command(name, expected).unwrap();
        assert!(cmd.contains(r#"gzip -dc > "$tmp""#), "{cmd}");
        assert!(cmd.contains(r#"wc -c < "$tmp""#), "{cmd}");
        assert!(cmd.contains(&format!("-eq {expected}")), "{cmd}");
        assert!(cmd.contains("chmod +x"), "{cmd}");
        assert!(cmd.contains("mv -f"), "{cmd}");
        assert!(cmd.contains("ln -sfn"), "{cmd}");
        assert!(
            cmd.contains(r#"trap 'rm -f "$tmp"' EXIT INT TERM HUP"#),
            "{cmd}"
        );
        assert!(cmd.contains("trap - EXIT INT TERM HUP"), "{cmd}");
        assert!(!cmd.contains("ZigShell"));
        assert!(!cmd.contains("multiprompt"));
    }

    #[tokio::test]
    async fn write_all_with_stall_timeout_allows_steady_progress_past_one_stall_window() {
        use tokio::io::AsyncReadExt as _;
        let (mut writer, mut reader) = tokio::io::duplex(4);
        let reader_task = tokio::spawn(async move {
            let mut buf = [0u8; 4];
            let mut collected = Vec::new();
            loop {
                tokio::time::sleep(Duration::from_millis(25)).await;
                match reader.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => collected.extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
            }
            collected
        });
        let payload: Vec<u8> = (0..40u8).collect();
        // Ten chunks paced 25ms apart take ~225ms total, well past one 150ms stall window,
        // but every individual chunk completes within 25ms.
        let res = write_all_with_stall_timeout(
            &mut writer,
            &payload,
            4,
            Duration::from_millis(150),
        )
        .await;
        assert!(res.is_ok(), "{res:?}");
        drop(writer);
        assert_eq!(reader_task.await.unwrap(), payload);
    }

    #[tokio::test]
    async fn write_all_with_stall_timeout_fails_when_writer_hangs() {
        let (mut writer, _reader) = tokio::io::duplex(4);
        let err = write_all_with_stall_timeout(
            &mut writer,
            &[0u8; 8],
            4,
            Duration::from_millis(40),
        )
        .await
        .expect_err("stalled writer must fail");
        assert!(err.to_string().contains("stalled"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gzip_install_command_round_trips_payload_through_shell() {
        let name = "multibotd-0.1.780-abcdef012345";
        let payload = b"#!/bin/sh\necho multibotd gzip\n".repeat(200);
        let compressed = compress_daemon_bytes_gzip(&payload).unwrap();
        let install_cmd = build_remote_gzip_install_command(name, payload.len()).unwrap();
        let fake_home = temp_dir("sh-gzip-deploy");

        let mut child = Command::new("sh")
            .args(["-c", &install_cmd])
            .env("HOME", &fake_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&compressed)
            .await
            .unwrap();
        assert!(child.wait().await.unwrap().success());
        assert_eq!(
            std::fs::read(fake_home.join(".multibot").join(name)).unwrap(),
            payload
        );

        let _ = std::fs::remove_dir_all(&fake_home);
    }

    #[tokio::test]
    async fn remote_deploy_commands_are_atomic_and_scoped_to_dot_multibot() {
        let name = "multibotd-0.1.9-2cf24dba5fb0";
        let payload = b"#!/bin/sh\necho multibotd\n";
        let check_cmd = build_remote_check_command(name).unwrap();
        let install_cmd = build_remote_install_command(name, payload.len()).unwrap();

        assert!(check_cmd.contains("test -f"));
        assert!(check_cmd.contains("test -x"));
        assert!(!check_cmd.contains("ln -sfn"));
        assert!(check_cmd.contains("$HOME/.multibot/multibotd"));

        assert!(install_cmd.contains("umask 077"));
        assert!(install_cmd.contains(r#"mkdir -p "$HOME/.multibot""#));
        assert!(install_cmd.contains(".tmp.$$"));
        assert!(install_cmd.contains(r#"trap 'rm -f "$tmp"' EXIT INT TERM HUP"#));
        assert!(install_cmd.contains("trap - EXIT INT TERM HUP"));
        assert!(install_cmd.contains("wc -c"));
        assert!(install_cmd.contains("chmod +x"));
        assert!(install_cmd.contains("mv -f"));
        assert!(install_cmd.contains("ln -sfn"));
        assert!(!install_cmd.contains("ZigShell"));
        assert!(!install_cmd.contains("multiprompt"));

        // Execute the actual generated POSIX shell commands against an isolated HOME on Unix.
        #[cfg(unix)]
        {
            let fake_home = temp_dir("sh-deploy");

            // 1. Check fails before install
            let st = Command::new("sh")
                .args(["-c", &check_cmd])
                .env("HOME", &fake_home)
                .status()
                .await
                .unwrap();
            assert!(!st.success());

            // 2. Truncated upload fails non-zero, cleans up .tmp.*, and never creates symlink
            let mut trunc = Command::new("sh")
                .args(["-c", &install_cmd])
                .env("HOME", &fake_home)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            trunc
                .stdin
                .take()
                .unwrap()
                .write_all(b"short")
                .await
                .unwrap();
            let trunc_st = trunc.wait().await.unwrap();
            assert!(!trunc_st.success());
            assert!(!fake_home.join(".multibot/multibotd").exists());
            let left_tmps: Vec<_> = std::fs::read_dir(fake_home.join(".multibot"))
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
                .collect();
            assert!(left_tmps.is_empty(), "truncated upload leaked tmp files");

            // 2b. Mid-upload SIGHUP cleans up .tmp.$$ cleanly under /bin/sh
            {
                let hup_install = build_remote_install_command(name, 100_000).unwrap();
                let mut hup_child = Command::new("/bin/sh")
                    .args(["-c", &hup_install])
                    .env("HOME", &fake_home)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let hup_pid = hup_child.id().unwrap();
                let mut hup_stdin = hup_child.stdin.take().unwrap();
                hup_stdin
                    .write_all(b"partial-bytes-before-hup")
                    .await
                    .unwrap();
                hup_stdin.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = Command::new("kill")
                    .args(["-s", "HUP", &hup_pid.to_string()])
                    .status()
                    .await;
                drop(hup_stdin);
                let hup_st = hup_child.wait().await.unwrap();
                assert!(!hup_st.success());
                let left_after_hup: Vec<_> = std::fs::read_dir(fake_home.join(".multibot"))
                    .unwrap()
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
                    .collect();
                assert!(
                    left_after_hup.is_empty(),
                    "SIGHUP mid-upload leaked tmp files: {left_after_hup:?}"
                );
            }

            // 3. Full upload succeeds, sets executable, updates symlink, and check now passes!
            let mut full = Command::new("sh")
                .args(["-c", &install_cmd])
                .env("HOME", &fake_home)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            full.stdin.take().unwrap().write_all(payload).await.unwrap();
            let full_st = full.wait().await.unwrap();
            assert!(full_st.success());
            assert!(fake_home.join(".multibot/multibotd").exists());
            assert_eq!(
                std::fs::read(fake_home.join(".multibot").join(name)).unwrap(),
                payload
            );

            let st2 = Command::new("sh")
                .args(["-c", &check_cmd])
                .env("HOME", &fake_home)
                .status()
                .await
                .unwrap();
            assert!(st2.success());

            let _ = std::fs::remove_dir_all(&fake_home);
        }
    }

    #[tokio::test]
    async fn hello_ack_upgrade_state_machine_upgrades_once_and_never_loops() {
        let make_conn = |ver: &str, hash: &str| {
            let (req_tx, _req_rx) = mpsc::unbounded_channel();
            let (ev_tx, ev_rx) = mpsc::unbounded_channel();
            let _ = ev_tx.send(ServerEvent::HelloAck {
                protocol_version: 1,
                daemon_version: ver.to_string(),
                hostname: "vps".into(),
                pid: 42,
                binary_hash: hash.to_string(),
            });
            DaemonConnection::from_channels_for_test(req_tx, ev_rx)
        };

        // Case A: version + hash match -> 0 redeploys, 1 connect, HelloAck buffered first
        let connects = Arc::new(AtomicUsize::new(0));
        let deploys = Arc::new(AtomicUsize::new(0));
        let (c_a, d_a) = (Arc::clone(&connects), Arc::clone(&deploys));
        let mut conn = connect_with_upgrade_loop(
            "0.1.5",
            "abcdef012345",
            Duration::from_secs(1),
            move || {
                c_a.fetch_add(1, Ordering::SeqCst);
                let conn = make_conn("0.1.5", "abcdef012345");
                async move { Ok(conn) }
            },
            move || {
                d_a.fetch_add(1, Ordering::SeqCst);
                async move { Ok(()) }
            },
        )
        .await
        .unwrap();
        assert_eq!(connects.load(Ordering::SeqCst), 1);
        assert_eq!(deploys.load(Ordering::SeqCst), 0);
        match conn.next_event().await.unwrap() {
            ServerEvent::HelloAck {
                daemon_version,
                binary_hash,
                ..
            } => {
                assert_eq!(daemon_version, "0.1.5");
                assert_eq!(binary_hash, "abcdef012345");
            }
            other => panic!("expected HelloAck, got {other:?}"),
        }

        // Case B: version mismatch on connect 1, match on connect 2 -> 1 redeploy, 2 connects, second HelloAck returned
        let connects = Arc::new(AtomicUsize::new(0));
        let deploys = Arc::new(AtomicUsize::new(0));
        let (c_b, d_b) = (Arc::clone(&connects), Arc::clone(&deploys));
        let mut conn = connect_with_upgrade_loop(
            "0.1.5",
            "abcdef012345",
            Duration::from_secs(1),
            move || {
                let n = c_b.fetch_add(1, Ordering::SeqCst);
                let conn = if n == 0 {
                    make_conn("0.1.4", "111111111111")
                } else {
                    make_conn("0.1.5", "abcdef012345")
                };
                async move { Ok(conn) }
            },
            move || {
                d_b.fetch_add(1, Ordering::SeqCst);
                async move { Ok(()) }
            },
        )
        .await
        .unwrap();
        assert_eq!(connects.load(Ordering::SeqCst), 2);
        assert_eq!(deploys.load(Ordering::SeqCst), 1);
        match conn.next_event().await.unwrap() {
            ServerEvent::HelloAck { daemon_version, .. } => assert_eq!(daemon_version, "0.1.5"),
            other => panic!("expected updated HelloAck, got {other:?}"),
        }

        // Case C: hash drift on same version -> 1 redeploy
        let connects = Arc::new(AtomicUsize::new(0));
        let deploys = Arc::new(AtomicUsize::new(0));
        let (c_c, d_c) = (Arc::clone(&connects), Arc::clone(&deploys));
        let _conn = connect_with_upgrade_loop(
            "0.1.5",
            "abcdef012345",
            Duration::from_secs(1),
            move || {
                let n = c_c.fetch_add(1, Ordering::SeqCst);
                let conn = if n == 0 {
                    make_conn("0.1.5", "999999999999")
                } else {
                    make_conn("0.1.5", "abcdef012345")
                };
                async move { Ok(conn) }
            },
            move || {
                d_c.fetch_add(1, Ordering::SeqCst);
                async move { Ok(()) }
            },
        )
        .await
        .unwrap();
        assert_eq!(connects.load(Ordering::SeqCst), 2);
        assert_eq!(deploys.load(Ordering::SeqCst), 1);

        // Case D: persistent mismatch -> stops after exactly MAX_REMOTE_UPGRADE_ATTEMPTS (1)
        let connects = Arc::new(AtomicUsize::new(0));
        let deploys = Arc::new(AtomicUsize::new(0));
        let (c_d, d_d) = (Arc::clone(&connects), Arc::clone(&deploys));
        let mut conn = connect_with_upgrade_loop(
            "0.1.5",
            "abcdef012345",
            Duration::from_secs(1),
            move || {
                c_d.fetch_add(1, Ordering::SeqCst);
                let conn = make_conn("0.1.0", "000000000000");
                async move { Ok(conn) }
            },
            move || {
                d_d.fetch_add(1, Ordering::SeqCst);
                async move { Ok(()) }
            },
        )
        .await
        .unwrap();
        assert_eq!(connects.load(Ordering::SeqCst), 2);
        assert_eq!(deploys.load(Ordering::SeqCst), MAX_REMOTE_UPGRADE_ATTEMPTS);
        assert!(matches!(
            conn.try_next_event(),
            Some(ServerEvent::HelloAck { daemon_version, .. }) if daemon_version == "0.1.0"
        ));
    }

    #[tokio::test]
    async fn hello_ack_eof_and_timeout_fail_closed() {
        for (keep_open, detail) in [(false, false), (false, true), (true, false)] {
            let (req_tx, _req_rx) = mpsc::unbounded_channel();
            let (ev_tx, ev_rx) = mpsc::unbounded_channel();
            if detail {
                ev_tx
                    .send(ServerEvent::Error {
                        code: "startup_failed".into(),
                        message: "daemon could not start".into(),
                    })
                    .unwrap();
            }
            let _sender = if keep_open {
                Some(ev_tx)
            } else {
                drop(ev_tx);
                None
            };
            let mut connection = Some(DaemonConnection::from_channels_for_test(req_tx, ev_rx));
            let result = connect_with_upgrade_loop(
                "0.1.235",
                "abcdef012345",
                Duration::from_millis(20),
                || std::future::ready(Ok(connection.take().unwrap())),
                || async { panic!("failed handshake must not deploy") },
            )
            .await;
            let err = result
                .err()
                .expect("missing HelloAck must fail")
                .to_string();
            if keep_open {
                assert!(
                    err.contains("Timed out waiting for daemon HelloAck"),
                    "{err}"
                );
            } else {
                assert!(
                    err.contains("Daemon connection closed before HelloAck"),
                    "{err}"
                );
                if detail {
                    assert!(err.contains("startup_failed"), "{err}");
                    assert!(err.contains("daemon could not start"), "{err}");
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preconnect_check_preserves_newer_active_daemon() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let home = temp_dir("no-downgrade");
        let dir = home.join(".multibot");
        std::fs::create_dir_all(&dir).unwrap();
        let old = "multibotd-0.1.220-aaaaaaaaaaaa";
        let new = "multibotd-0.1.235-bbbbbbbbbbbb";
        for name in [old, new] {
            let path = dir.join(name);
            std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        symlink(dir.join(new), dir.join("multibotd")).unwrap();
        for cached in [true, false] {
            if !cached {
                std::fs::remove_file(dir.join(old)).unwrap();
            }
            let status = Command::new("sh")
                .args(["-c", &build_remote_check_command(old).unwrap()])
                .env("HOME", &home)
                .status()
                .await
                .unwrap();
            assert!(status.success(), "active daemon needs no bootstrap");
            assert_eq!(
                std::fs::read_link(dir.join("multibotd")).unwrap(),
                dir.join(new)
            );
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn remote_bootstrap_and_handshake_only_activate_eligible_versions() {
        async fn install(home: &Path, name: &str, payload: &[u8], force: bool) {
            let command = build_remote_install_command_inner(name, payload.len(), force).unwrap();
            let mut child = Command::new("sh")
                .args(["-c", &command])
                .env("HOME", home)
                .stdin(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(payload)
                .await
                .unwrap();
            assert!(child.wait().await.unwrap().success());
        }

        fn payload(version: &str, hash: &str) -> Vec<u8> {
            let ack = encode_line(&ServerEvent::HelloAck {
                protocol_version: 1,
                daemon_version: version.into(),
                hostname: "vps".into(),
                pid: 42,
                binary_hash: hash.into(),
            })
            .unwrap();
            format!("#!/bin/sh\nread -r hello\nprintf '%s' '{ack}'\n").into_bytes()
        }

        for (local, remote, upgrades) in [("0.1.220", "0.1.235", 0), ("0.1.235", "0.1.220", 1)] {
            let home = temp_dir("bootstrap-handshake");
            let local_name = remote_versioned_binary_name(local, "aaaaaaaaaaaa");
            let remote_name = remote_versioned_binary_name(remote, "bbbbbbbbbbbb");
            let local_bytes = payload(local, "aaaaaaaaaaaa");
            let remote_bytes = payload(remote, "bbbbbbbbbbbb");

            // Missing and non-executable active binaries must both bootstrap.
            install(&home, &local_name, &local_bytes, false).await;
            let active = home.join(".multibot/multibotd");
            std::fs::remove_file(&active).unwrap();
            std::fs::write(&active, b"not executable").unwrap();
            install(&home, &local_name, &local_bytes, false).await;
            assert_eq!(
                std::fs::read_link(&active).unwrap(),
                home.join(".multibot").join(&local_name)
            );

            install(&home, &remote_name, &remote_bytes, true).await;
            // A bootstrap upload already in flight must leave an active daemon alone.
            install(&home, &local_name, &local_bytes, false).await;
            assert_eq!(
                std::fs::read_link(&active).unwrap(),
                home.join(".multibot").join(&remote_name)
            );
            assert!(
                Command::new("sh")
                    .args(["-c", &build_remote_check_command(&local_name).unwrap()])
                    .env("HOME", &home)
                    .status()
                    .await
                    .unwrap()
                    .success()
            );

            let deploys = AtomicUsize::new(0);
            let mut conn = connect_with_upgrade_loop(
                local,
                "aaaaaaaaaaaa",
                Duration::from_secs(1),
                || {
                    let mut command = Command::new("sh");
                    command
                        .args(["-c", build_remote_launch_command()])
                        .env("HOME", &home)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .kill_on_drop(true);
                    std::future::ready(DaemonConnection::from_child(command.spawn().unwrap(), true))
                },
                || async {
                    deploys.fetch_add(1, Ordering::SeqCst);
                    install(&home, &local_name, &local_bytes, true).await;
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert_eq!(deploys.load(Ordering::SeqCst), upgrades);
            let expected = if upgrades == 1 { local } else { remote };
            assert!(matches!(conn.next_event().await,
                Some(ServerEvent::HelloAck { daemon_version, .. }) if daemon_version == expected));
            let expected_name = if upgrades == 1 {
                &local_name
            } else {
                &remote_name
            };
            assert_eq!(
                std::fs::read_link(&active).unwrap(),
                home.join(".multibot").join(expected_name)
            );
            drop(conn);
            std::fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn typed_request_helpers_encode_all_slice1_and_slice2_requests() {
        let (req_tx, mut req_rx) = mpsc::unbounded_channel();
        let (_ev_tx, ev_rx) = mpsc::unbounded_channel();
        let conn = DaemonConnection::from_channels_for_test(req_tx, ev_rx);

        // Slice 1 helpers (6)
        conn.ping(42).unwrap();
        conn.list_sessions(Some(50)).unwrap();
        conn.read_history("s1", "/p.jsonl", AgentKind::Claude, Some(20))
            .unwrap();
        conn.watch_session("s1", "/p.jsonl", AgentKind::Codex)
            .unwrap();
        conn.unwatch_session().unwrap();
        conn.send_prompt("s1", AgentKind::Claude, Some("/repo".into()), "hi")
            .unwrap();

        // Slice 2 helpers (13)
        conn.watch_directory().unwrap();
        conn.unwatch_directory().unwrap();
        conn.unwatch_session_by_id("s1").unwrap();
        conn.read_history_page(
            "s1",
            "/p.jsonl",
            AgentKind::Claude,
            None,
            Some(1024),
            Some(512 * 1024),
            Some("abc".into()),
        )
        .unwrap();
        conn.interrupt_session("s1", AgentKind::Claude).unwrap();
        conn.steer_session("s1", AgentKind::Codex, Some("/repo".into()), "steer")
            .unwrap();
        conn.cancel_queued_prompt("s1", "q-1").unwrap();
        conn.spawn_session(
            AgentKind::Antigravity,
            "/repo",
            Some("Title".into()),
            Some("init".into()),
        )
        .unwrap();
        conn.rename_session("s1", AgentKind::Claude, "/p.jsonl", "New Title")
            .unwrap();
        conn.archive_session("s1", AgentKind::Claude, "/p.jsonl", true)
            .unwrap();
        conn.unarchive_session("s1").unwrap();
        conn.search_history("r1", "s1", "/p.jsonl", AgentKind::Claude, "needle")
            .unwrap();
        conn.list_commands(AgentKind::Claude, Some("/repo".into()))
            .unwrap();

        let mut received = Vec::new();
        while let Ok(req) = req_rx.try_recv() {
            received.push(req);
        }
        assert_eq!(received.len(), 19);
        assert_eq!(received[0], ClientRequest::Ping { nonce: 42 });
        assert_eq!(
            received[4],
            ClientRequest::UnwatchSession { session_id: None }
        );
        assert_eq!(received[6], ClientRequest::WatchDirectory);
        assert_eq!(received[7], ClientRequest::UnwatchDirectory);
        assert_eq!(
            received[8],
            ClientRequest::UnwatchSession {
                session_id: Some("s1".into())
            }
        );
        assert_eq!(
            received[9],
            ClientRequest::ReadHistory {
                session_id: "s1".into(),
                source_path: "/p.jsonl".into(),
                agent: AgentKind::Claude,
                tail: None,
                before_offset: Some(1024),
                max_bytes: Some(512 * 1024),
                known_probe: Some("abc".into()),
            }
        );
        assert_eq!(
            received[18],
            ClientRequest::ListCommands {
                agent: AgentKind::Claude,
                cwd: Some("/repo".into()),
            }
        );
    }

    #[test]
    fn validate_ssh_host_rejects_trailing_control_chars_before_trim() {
        let bad_host = SshHostConfig {
            name: "vps".into(),
            hostname: "10.0.0.1\n".into(),
            user: "ubuntu".into(),
            port: 22,
            identity_file: None,
        };
        assert!(validate_ssh_host(&bad_host).is_err());

        let bad_user = SshHostConfig {
            name: "vps".into(),
            hostname: "10.0.0.1".into(),
            user: "ubuntu\r".into(),
            port: 22,
            identity_file: None,
        };
        assert!(validate_ssh_host(&bad_user).is_err());
    }

    #[test]
    fn resolve_ssh_program_falls_back_when_path_omits_ssh() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = std::env::temp_dir().join(format!("multibot-ssh-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tmp = TempDir(root);
        let path_dir = tmp.0.join("on-path");
        let fallback_dir = tmp.0.join("fallback");
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::create_dir_all(&fallback_dir).unwrap();

        let missing_fallback = fallback_dir.join("missing.exe");
        let existing_fallback = fallback_dir.join("ssh.exe");
        std::fs::write(&existing_fallback, b"").unwrap();
        let candidates = [missing_fallback, existing_fallback.clone()];

        // Empty PATH -> uses first existing fallback candidate.
        let empty_path = std::ffi::OsStr::new("");
        assert_eq!(
            resolve_ssh_program_with("ssh", "ssh.exe", Some(empty_path), &candidates),
            existing_fallback.as_os_str()
        );
        assert_eq!(
            resolve_ssh_program_with("ssh", "ssh.exe", None, &candidates),
            existing_fallback.as_os_str()
        );

        // Neither PATH nor fallback exists -> preserves default_name.
        assert_eq!(
            resolve_ssh_program_with("ssh", "ssh.exe", None, &[tmp.0.join("nope.exe")]),
            std::ffi::OsStr::new("ssh")
        );

        // Present on PATH -> preserves default_name instead of overriding PATH precedence.
        std::fs::write(path_dir.join("ssh.exe"), b"").unwrap();
        let path_env = std::env::join_paths([&path_dir]).unwrap();
        assert_eq!(
            resolve_ssh_program_with("ssh", "ssh.exe", Some(&path_env), &candidates),
            std::ffi::OsStr::new("ssh")
        );
    }
}
