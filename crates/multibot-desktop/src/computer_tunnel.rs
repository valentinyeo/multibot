//! Lazy SSH tunnel behind the Computer View pane (MBRU-438).
//!
//! The remote desktop stack (`x11vnc` on `127.0.0.1:5900`, `websockify` on
//! `127.0.0.1:6080`) listens on the host's own loopback, so the pane can only load it
//! through a forward. [`ComputerTunnel`] owns exactly one `ssh -N -L` child: it picks a
//! free local port, waits until that port accepts a connection, then hands the pane a
//! noVNC URL on `127.0.0.1`.
//!
//! The VNC password comes from a second, short-lived ssh call that runs
//! `x11vnc -showrfbauth` remotely. It only ever travels from that command's stdout into
//! the webview's URL fragment: it is never logged, never remembered in settings and
//! never rendered in the toolbar, and it is not part of the URL the pane displays.
//!
//! Hard Invariant #4 is why the tunnel is a `Child` the pane owns instead of a helper
//! process: dropping the pane kills the forward, so a closed Computer View leaves no
//! `ssh` behind.

use std::io::Read as _;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use multibot_core::SshHostConfig;
use multibot_core::daemon_client::validate_ssh_host;

use super::{SafeUrl, validate_url};

/// The port `websockify` serves noVNC on, on the remote host's loopback.
pub(crate) const DEFAULT_REMOTE_NOVNC_PORT: u16 = 6080;

/// Longest VNC password `x11vnc` stores, and the longest one this module accepts.
const MAX_VNC_PASSWORD_LEN: usize = 8;

/// Prefix `x11vnc -showrfbauth` prints in front of the decrypted password.
const X11VNC_PASSWORD_PREFIX: &str = "rfbDecryptPasswdFromFile pass: ";

/// Remote command that prints the stored VNC password once and exits.
const X11VNC_PASSWORD_COMMAND: &str = "x11vnc -norc -showrfbauth \"$HOME/.vnc/passwd\"";

/// How long the forward may take to accept connections before the pane gives up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

/// Poll cadence while the forward comes up.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Per-attempt socket timeout, so one dead probe cannot eat the whole budget.
const PROBE_TIMEOUT: Duration = Duration::from_millis(150);

/// Bound on the password command, which must never stall the pane.
const PASSWORD_TIMEOUT: Duration = Duration::from_secs(3);

/// Cap on bytes read from a child, so a chatty remote cannot grow memory.
const MAX_CHILD_OUTPUT_BYTES: u64 = 4096;

/// Builds the `ssh` argv that forwards a local loopback port to the remote noVNC port.
///
/// The host, user, port and identity file are validated with the same
/// [`validate_ssh_host`] the daemon launcher uses, so a configured value can never
/// smuggle an OpenSSH option (`-oProxyCommand=…`) through the argument list.
pub(crate) fn build_computer_tunnel_ssh_args(
    host: &SshHostConfig,
    local_port: u16,
    remote_port: u16,
) -> anyhow::Result<Vec<String>> {
    if local_port == 0 || remote_port == 0 {
        anyhow::bail!("desktop tunnel ports must be between 1 and 65535");
    }
    let mut args = vec![
        "-N".to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-o".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=10".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=5".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=2".to_string(),
        "-L".to_string(),
        format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"),
    ];
    push_ssh_destination(&mut args, host)?;
    Ok(args)
}

/// Builds the one-shot `ssh` argv that reads the VNC password from the remote host.
///
/// Same validated destination as the forward, with no `-N` and no `-L`, plus the
/// `x11vnc -showrfbauth` command as a single argv element so nothing is
/// shell-interpolated on this side.
pub(crate) fn build_computer_vnc_auth_ssh_args(host: &SshHostConfig) -> anyhow::Result<Vec<String>> {
    let mut args = vec![
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-o".to_string(),
        "ConnectTimeout=10".to_string(),
    ];
    push_ssh_destination(&mut args, host)?;
    args.push(X11VNC_PASSWORD_COMMAND.to_string());
    Ok(args)
}

/// Appends the identity options, `-p`, `--` and `user@hostname` after validating the whole host entry.
fn push_ssh_destination(args: &mut Vec<String>, host: &SshHostConfig) -> anyhow::Result<()> {
    validate_ssh_host(host)?;
    host.push_ssh_identity_args(args)?;
    args.push("-p".to_string());
    args.push(host.port.to_string());
    args.push("--".to_string());
    args.push(host.ssh_target());
    Ok(())
}

/// Reads the password out of `x11vnc -showrfbauth` stdout.
///
/// Only a line carrying [`X11VNC_PASSWORD_PREFIX`] counts, and only when what follows
/// looks like a VNC password: 1 to 8 printable ASCII bytes. Anything else is treated as
/// "no password available", because a malformed value is worse than an empty one.
pub(crate) fn parse_x11vnc_rfbauth_stdout(stdout: &str) -> Option<String> {
    let raw = stdout
        .lines()
        .find_map(|line| line.strip_prefix(X11VNC_PASSWORD_PREFIX))?;
    // Trailing spaces are part of the password; only the line ending is not.
    let password = raw.trim_end_matches(['\r', '\n']);
    if password.is_empty() || password.len() > MAX_VNC_PASSWORD_LEN {
        return None;
    }
    if !password.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        return None;
    }
    Some(password.to_string())
}

/// Builds the URL the pane displays and the URL the webview navigates to.
///
/// The displayed URL never carries the password, so the toolbar, the status line and
/// the remembered address stay clean. The navigation URL appends the percent-encoded
/// password as a fragment, which noVNC's own `#password=` handling decodes.
pub(crate) fn build_novnc_urls(local_port: u16, password: Option<&str>) -> (SafeUrl, String) {
    let display = format!("http://127.0.0.1:{local_port}/vnc.html?autoconnect=1&resize=scale");
    let display_url = validate_url(&display).expect("loopback noVNC url is valid");
    let navigate_url = match password.filter(|password| !password.is_empty()) {
        Some(password) => format!("{display}#password={}", percent_encode(password)),
        None => display,
    };
    (display_url, navigate_url)
}

/// Percent-encodes every byte that is not an RFC 3986 unreserved character.
fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// A single-purpose local forward to the remote noVNC port, alive only while the pane is.
pub(crate) struct ComputerTunnel {
    child: Child,
    local_port: u16,
}

impl ComputerTunnel {
    /// Opens the forward and, when the remote allows it, fetches the VNC password.
    ///
    /// Blocks for at most [`CONNECT_TIMEOUT`] plus [`PASSWORD_TIMEOUT`], so it is meant
    /// for `spawn_blocking`. Every failure path kills the ssh child it started before
    /// returning.
    pub(crate) fn open(
        host: &SshHostConfig,
        remote_port: u16,
    ) -> Result<(Self, Option<String>), String> {
        let local_port = free_loopback_port()?;
        let args = build_computer_tunnel_ssh_args(host, local_port, remote_port)
            .map_err(|error| format!("Could not prepare the VPS desktop tunnel: {error}"))?;
        let mut child = spawn_computer_tunnel(&args)
            .map_err(|error| format!("Could not start the SSH client: {error}"))?;

        let addr = SocketAddr::from(([127, 0, 0, 1], local_port));
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            if let Ok(Some(_)) = child.try_wait() {
                // Drained so the ssh child never dies with a full stderr pipe, and
                // deliberately not shown: the reason may name the host's own paths.
                let _ = read_child_stderr(&mut child);
                return Err("Could not open VPS desktop tunnel.".to_string());
            }
            if TcpStream::connect_timeout(&addr, PROBE_TIMEOUT).is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Timed out connecting to VPS desktop.".to_string());
            }
            std::thread::sleep(POLL_INTERVAL);
        }

        let password = fetch_vnc_password(host);
        Ok((
            Self {
                child,
                local_port,
            },
            password,
        ))
    }

    /// The loopback port forwarding to the remote noVNC server.
    pub(crate) fn local_port(&self) -> u16 {
        self.local_port
    }
}

impl Drop for ComputerTunnel {
    fn drop(&mut self) {
        // Hard Invariant #4: no forward outlives the pane that opened it.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reserves a loopback port by binding to port 0 and releasing it.
fn free_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| format!("Could not reserve a local port: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("Could not read the reserved local port: {error}"))?
        .port();
    drop(listener);
    Ok(port)
}

fn spawn_computer_tunnel(args: &[String]) -> std::io::Result<Child> {
    let mut cmd = Command::new(multibot_core::resolve_ssh_program("ssh"));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    cmd.spawn()
}

/// Runs the one-shot password command and parses its stdout.
///
/// Every failure is `None` on purpose: a tunnel without a password still shows the
/// desktop, and noVNC falls back to its own prompt.
fn fetch_vnc_password(host: &SshHostConfig) -> Option<String> {
    let args = build_computer_vnc_auth_ssh_args(host).ok()?;
    let mut cmd = Command::new(multibot_core::resolve_ssh_program("ssh"));
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apply_no_window(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };

    // The read blocks until ssh exits, so it runs on its own thread and the caller
    // waits with a deadline. Killing the child closes the pipe and ends that thread.
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = std::io::BufReader::new(stdout)
            .take(MAX_CHILD_OUTPUT_BYTES)
            .read_to_end(&mut buffer);
        let _ = tx.send(buffer);
    });

    match rx.recv_timeout(PASSWORD_TIMEOUT) {
        Ok(bytes) => {
            let _ = child.wait();
            parse_x11vnc_rfbauth_stdout(&String::from_utf8_lossy(&bytes))
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// Reads at most [`MAX_CHILD_OUTPUT_BYTES`] of a finished child's stderr.
fn read_child_stderr(child: &mut Child) -> Option<String> {
    let stderr = child.stderr.take()?;
    let mut buffer = String::new();
    let _ = stderr
        .take(MAX_CHILD_OUTPUT_BYTES)
        .read_to_string(&mut buffer);
    Some(buffer)
}

/// Keeps the console window of a child process hidden on Windows.
fn apply_no_window(#[allow(unused_variables)] cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> SshHostConfig {
        SshHostConfig {
            name: "vps".into(),
            hostname: "10.0.0.1".into(),
            user: "ubuntu".into(),
            port: 22,
            identity_file: None,
        }
    }

    #[test]
    fn tunnel_args_forward_the_novnc_port_with_a_keepalive() {
        let args = build_computer_tunnel_ssh_args(&host(), 43117, DEFAULT_REMOTE_NOVNC_PORT).unwrap();
        assert_eq!(args[0], "-N");
        for option in [
            "BatchMode=yes",
            "StrictHostKeyChecking=accept-new",
            "ExitOnForwardFailure=yes",
            "ConnectTimeout=10",
            "ServerAliveInterval=5",
            "ServerAliveCountMax=2",
        ] {
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "-o" && pair[1] == option),
                "missing -o {option}"
            );
        }
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "-L" && pair[1] == "127.0.0.1:43117:127.0.0.1:6080")
        );
        assert!(args.windows(2).any(|pair| pair[0] == "-p" && pair[1] == "22"));
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args[args.len() - 1], "ubuntu@10.0.0.1");
        assert!(!args.iter().any(|arg| arg.contains("passwd")));
    }

    #[test]
    fn tunnel_args_carry_the_identity_file_after_the_forward() {
        let with_key = SshHostConfig {
            identity_file: Some("C:/Users/Example User/id_ed25519".into()),
            port: 2222,
            ..host()
        };
        let args = build_computer_tunnel_ssh_args(&with_key, 41000, 6080).unwrap();
        assert!(args.windows(2).any(|pair| pair[0] == "-p" && pair[1] == "2222"));
        for args in [args, build_computer_vnc_auth_ssh_args(&with_key).unwrap()] {
            let options = args.split(|arg| arg == "--").next().unwrap();
            assert!(
                options.windows(4).any(|window| window
                    == [
                        "-o",
                        "IdentitiesOnly=yes",
                        "-i",
                        "C:/Users/Example User/id_ed25519"
                    ]),
                "{args:?}"
            );
        }
    }

    #[test]
    fn args_leave_key_choice_to_ssh_without_an_identity_file() {
        for args in [
            build_computer_tunnel_ssh_args(&host(), 41000, 6080).unwrap(),
            build_computer_vnc_auth_ssh_args(&host()).unwrap(),
        ] {
            assert!(
                !args.iter().any(|arg| arg == "-i" || arg == "IdentitiesOnly=yes"),
                "{args:?}"
            );
        }
    }

    #[test]
    fn tunnel_args_reject_option_injection() {
        let bad_host = SshHostConfig {
            hostname: "-oProxyCommand=evil".into(),
            ..host()
        };
        assert!(build_computer_tunnel_ssh_args(&bad_host, 41000, 6080).is_err());
        let bad_user = SshHostConfig {
            user: "-lroot".into(),
            ..host()
        };
        assert!(build_computer_tunnel_ssh_args(&bad_user, 41000, 6080).is_err());
        let bad_identity = SshHostConfig {
            identity_file: Some("-oProxyCommand=evil".into()),
            ..host()
        };
        assert!(build_computer_tunnel_ssh_args(&bad_identity, 41000, 6080).is_err());
        assert!(build_computer_tunnel_ssh_args(&host(), 41000, 0).is_err());
    }

    #[test]
    fn password_args_ask_x11vnc_without_forwarding() {
        let args = build_computer_vnc_auth_ssh_args(&host()).unwrap();
        assert!(!args.iter().any(|arg| arg.as_str() == "-N"));
        assert!(!args.iter().any(|arg| arg.as_str() == "-L"));
        assert_eq!(
            args.last().unwrap(),
            "x11vnc -norc -showrfbauth \"$HOME/.vnc/passwd\""
        );
        assert_eq!(args[args.len() - 3], "--");
        assert_eq!(args[args.len() - 2], "ubuntu@10.0.0.1");
        let accept_new_pos = args
            .windows(2)
            .position(|pair| pair == ["-o", "StrictHostKeyChecking=accept-new"])
            .expect("expected -o StrictHostKeyChecking=accept-new");
        assert!(accept_new_pos < args.len() - 3);
    }

    #[test]
    fn password_parse_takes_the_marked_line_only() {
        let stdout = "x11vnc: 1 clients\nrfbDecryptPasswdFromFile pass: s3cret\n";
        assert_eq!(
            parse_x11vnc_rfbauth_stdout(stdout),
            Some("s3cret".to_string())
        );
        let crlf = "noise\r\nrfbDecryptPasswdFromFile pass: abc123\r\n";
        assert_eq!(
            parse_x11vnc_rfbauth_stdout(crlf),
            Some("abc123".to_string())
        );
        let spaced = "rfbDecryptPasswdFromFile pass: ab c\n";
        assert_eq!(parse_x11vnc_rfbauth_stdout(spaced), Some("ab c".to_string()));
    }

    #[test]
    fn password_parse_rejects_garbage() {
        assert_eq!(parse_x11vnc_rfbauth_stdout(""), None);
        assert_eq!(
            parse_x11vnc_rfbauth_stdout("rfbDecryptPasswdFromFile pass: \n"),
            None
        );
        assert_eq!(
            parse_x11vnc_rfbauth_stdout("rfbDecryptPasswdFromFile pass: 123456789\n"),
            None
        );
        assert_eq!(
            parse_x11vnc_rfbauth_stdout("rfbDecryptPasswdFromFile pass: bad\tpass\n"),
            None
        );
        assert_eq!(
            parse_x11vnc_rfbauth_stdout("rfbDecryptPasswdFromFile pass: pa\u{7f}ss\n"),
            None
        );
        assert_eq!(
            parse_x11vnc_rfbauth_stdout("unrelated line: s3cret\n"),
            None
        );
    }

    #[test]
    fn novnc_urls_keep_the_password_out_of_the_display_url() {
        let (display, navigate) = build_novnc_urls(43117, Some("s3cr t/*"));
        assert_eq!(
            display.as_str(),
            "http://127.0.0.1:43117/vnc.html?autoconnect=1&resize=scale"
        );
        assert_eq!(
            navigate,
            "http://127.0.0.1:43117/vnc.html?autoconnect=1&resize=scale#password=s3cr%20t%2F%2A"
        );
        assert!(!display.as_str().contains("s3cr"));
        assert!(!display.as_str().contains("password"));
        assert_eq!(display.host(), "127.0.0.1");
    }

    #[test]
    fn novnc_urls_match_when_there_is_no_password() {
        let (display, navigate) = build_novnc_urls(43117, None);
        assert_eq!(navigate, display.as_str());
        let (display, navigate) = build_novnc_urls(43117, Some(""));
        assert_eq!(navigate, display.as_str());
    }
}
