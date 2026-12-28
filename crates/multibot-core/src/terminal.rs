use crate::SshHostConfig;
use anyhow::Result;
use multibot_proto::{AgentKind, SessionSummary};

/// Longest session id a CLI resume accepts.
const MAX_RESUME_ID_CHARS: usize = 128;
/// Replaces the current process with the user's login shell.
const EXEC_LOGIN_SHELL: &str = r#"exec "${SHELL:-/bin/sh}" -l"#;

/// One chat, resumed in its agent's own interactive CLI.
///
/// The fields stay private so the only way to get one is through [`SessionCliResume::new`],
/// which means every id that reaches a command line has been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCliResume {
    program: &'static str,
    resume_arg: &'static str,
    session_id: String,
}

impl SessionCliResume {
    /// `None` for agents with no interactive resume, and for ids that are not plain words.
    /// A leading `-` is refused too, or the id would reach the CLI as a flag.
    pub fn new(agent: AgentKind, session_id: &str) -> Option<Self> {
        let (program, resume_arg) = match agent {
            AgentKind::Claude => ("claude", "--resume"),
            AgentKind::Codex => ("codex", "resume"),
            AgentKind::Antigravity => ("agy", "--conversation"),
            AgentKind::Shell | AgentKind::Pi | AgentKind::Cursor => return None,
        };
        let safe = !session_id.is_empty()
            && session_id.len() <= MAX_RESUME_ID_CHARS
            && !session_id.starts_with('-')
            && session_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        safe.then(|| Self {
            program,
            resume_arg,
            session_id: session_id.to_string(),
        })
    }

    /// The resume for `session`, once the daemon has reported its native id.
    pub fn for_session(session: &SessionSummary) -> Option<Self> {
        Self::new(session.agent, session.native_session_id.as_deref()?)
    }

    pub fn argv(&self) -> [&str; 3] {
        [self.program, self.resume_arg, &self.session_id]
    }
}

/// Identifies what the pane is attached to. Used for the header label and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalTarget {
    /// Interactive SSH login shell on a configured host.
    Ssh {
        host_label: String,
        target: String,
        cwd: Option<String>,
    },
    /// Local login shell (offline or no SSH host configured).
    Local { cwd: Option<String> },
}

impl TerminalTarget {
    pub fn label(&self) -> String {
        match self {
            Self::Ssh { target, cwd, .. } => match cwd.as_deref() {
                Some(cwd) if !cwd.trim().is_empty() => format!("{target}:{cwd}"),
                _ => target.clone(),
            },
            Self::Local { cwd } => match cwd.as_deref() {
                Some(cwd) if !cwd.trim().is_empty() => format!("local:{cwd}"),
                _ => "local".to_string(),
            },
        }
    }

    pub fn is_ssh(&self) -> bool {
        matches!(self, Self::Ssh { .. })
    }
}

/// Escapes `path` as a single POSIX shell word so `cd <path>` cannot be injected into.
///
/// Returns `None` for paths carrying control characters, so a hostile `cwd` from a remote
/// session listing never reaches the remote shell.
pub fn posix_shell_quote(path: &str) -> Option<String> {
    if path.chars().any(char::is_control) {
        return None;
    }
    let mut quoted = String::with_capacity(path.len() + 2);
    quoted.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    Some(quoted)
}

/// `cd -- '<cwd>'; ` for a usable `cwd`, else nothing.
///
/// The `cwd` goes through [`posix_shell_quote`], so no shell metacharacter can break out.
fn cd_prefix(cwd: Option<&str>) -> String {
    cwd.map(str::trim)
        .filter(|cwd| !cwd.is_empty())
        .and_then(posix_shell_quote)
        .map(|quoted| format!("cd -- {quoted} 2>/dev/null; "))
        .unwrap_or_default()
}

/// Builds the remote command run by `ssh -tt`: an optional safe `cd`, then `exec $SHELL -l`.
pub fn build_remote_shell_command(cwd: Option<&str>) -> String {
    format!("{}{EXEC_LOGIN_SHELL}", cd_prefix(cwd))
}

/// Builds the POSIX command that resumes a chat in its CLI, then leaves a login shell behind
/// so the pane stays usable after the CLI quits.
///
/// `ssh host <command>` runs before any login profile, so `~/.local/bin` and
/// `~/.npm-global/bin`, where the agent CLIs are installed, have to be put on `PATH` here.
pub fn build_remote_cli_resume_command(resume: &SessionCliResume, cwd: Option<&str>) -> String {
    format!(
        r#"export PATH="$HOME/.local/bin:$HOME/.npm-global/bin:$PATH"; {}{}; {EXEC_LOGIN_SHELL}"#,
        cd_prefix(cwd),
        resume.argv().join(" ")
    )
}

/// Program and argv that resume a chat on this machine. Both forms end in a live shell.
pub fn local_cli_resume_command(resume: &SessionCliResume) -> (String, Vec<String>) {
    if cfg!(windows) {
        // `/K` resolves the `.cmd` shims npm installs and keeps the prompt once the CLI quits.
        let mut args = vec!["/K".to_string()];
        args.extend(resume.argv().map(str::to_string));
        ("cmd.exe".to_string(), args)
    } else {
        let command = build_remote_cli_resume_command(resume, None);
        ("/bin/sh".to_string(), vec!["-c".to_string(), command])
    }
}

/// Builds the `ssh` argv for an interactive PTY (`ssh -tt ...`): a login shell, or the
/// agent's own CLI when `resume` is set.
///
/// The identity file is validated by [`SshHostConfig::validated_identity_file`] and passed
/// as its own argv element, never interpolated. `--` terminates option parsing before the
/// destination so a hostile hostname can never become an ssh flag.
pub fn build_ssh_pty_args(
    host: &SshHostConfig,
    cwd: Option<&str>,
    resume: Option<&SessionCliResume>,
) -> Result<Vec<String>> {
    if host.port == 0 {
        anyhow::bail!("SSH port must be > 0");
    }
    let target = host.ssh_target();
    if target.is_empty() {
        anyhow::bail!("SSH host has no hostname");
    }
    let mut args: Vec<String> = vec![
        "-tt".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=15".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
    ];
    if let Some(identity) = host.validated_identity_file()? {
        args.push("-i".to_string());
        args.push(identity.to_string());
    }
    args.push("-p".to_string());
    args.push(host.port.to_string());
    args.push("--".to_string());
    args.push(target);
    args.push(match resume {
        Some(resume) => build_remote_cli_resume_command(resume, cwd),
        None => build_remote_shell_command(cwd),
    });
    Ok(args)
}
/// Login shell used in local/offline mode, resolved per platform.
pub fn default_local_shell() -> String {
    if cfg!(windows) {
        std::env::var("COMSPEC")
            .ok()
            .filter(|comspec| !comspec.trim().is_empty())
            .unwrap_or_else(|| "cmd.exe".to_string())
    } else {
        std::env::var("SHELL")
            .ok()
            .filter(|shell| !shell.trim().is_empty())
            .unwrap_or_else(|| "/bin/sh".to_string())
    }
}

/// Returns the configured host for `host_label`, when it has a usable hostname.
fn matched_host<'a>(hosts: &'a [SshHostConfig], host_label: &str) -> Option<&'a SshHostConfig> {
    hosts
        .iter()
        .find(|host| host.name == host_label)
        .filter(|host| !host.hostname.trim().is_empty())
}

/// Resolves the pane target plus the host config needed to build its argv.
///
/// `host_label` is the host the active session lives on (`"local"` when offline).
/// Matching is by exact configured host name only, so a session on an unconfigured or
/// offline label gets a local login shell instead of silently SSH-ing into another server.
pub fn resolve_terminal_transport(
    hosts: &[SshHostConfig],
    host_label: &str,
    cwd: Option<&str>,
) -> (TerminalTarget, Option<SshHostConfig>) {
    let host = matched_host(hosts, host_label);
    let target = match host {
        Some(host) => TerminalTarget::Ssh {
            host_label: host_label.to_string(),
            target: host.ssh_target(),
            cwd: cwd.map(str::to_string),
        },
        None => TerminalTarget::Local {
            cwd: cwd.map(str::to_string),
        },
    };
    (target, host.cloned())
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
