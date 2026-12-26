use crate::SshHostConfig;
use anyhow::Result;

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

/// Builds the remote command run by `ssh -tt`: an optional safe `cd`, then `exec $SHELL -l`.
///
/// The `cwd` goes through [`posix_shell_quote`], so no shell metacharacter can break out.
pub fn build_remote_shell_command(cwd: Option<&str>) -> String {
    let login_shell = r#"exec "${SHELL:-/bin/sh}" -l"#;
    match cwd.map(str::trim).filter(|cwd| !cwd.is_empty()) {
        Some(cwd) => match posix_shell_quote(cwd) {
            Some(quoted) => format!("cd -- {quoted} 2>/dev/null; {login_shell}"),
            None => login_shell.to_string(),
        },
        None => login_shell.to_string(),
    }
}

/// Builds the `ssh` argv for an interactive PTY (`ssh -tt ...`).
///
/// The identity file is validated by [`SshHostConfig::validated_identity_file`] and passed
/// as its own argv element, never interpolated. `--` terminates option parsing before the
/// destination so a hostile hostname can never become an ssh flag.
pub fn build_ssh_pty_args(host: &SshHostConfig, cwd: Option<&str>) -> Result<Vec<String>> {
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
    args.push(build_remote_shell_command(cwd));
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
