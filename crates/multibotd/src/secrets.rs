//! Secrets the desktop hands over instead of sending them in a prompt.
//!
//! Each one gets its own `0600` file under `~/.multibot/secrets/`, and the agent is told the path.
//! Files older than 24 hours are removed whenever new secrets arrive.

use crate::process::resolve_binary_with_path;
use crate::providers::{now_ms, write_text_atomic};
use anyhow::{Context, Result, bail};
use multibot_proto::{
    SecretInput, ServerEvent, StagedSecretRef, is_valid_op_ref, is_valid_secret_name,
};
use std::ffi::OsStr;
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc;

const SECRETS_DIR: &str = ".multibot/secrets";
const SECRET_TTL: Duration = Duration::from_secs(24 * 3600);
const MAX_SECRETS: usize = 100;
const MAX_SECRET_BYTES: usize = 64 * 1024;
/// Shorter than the desktop's own wait, so the user sees this error and not a timeout.
const OP_TIMEOUT: Duration = Duration::from_secs(20);

/// 1Password can take seconds, so this never runs on the daemon's request loop.
#[cold]
#[inline(never)]
pub(crate) fn stage_in_background(
    home: &Path,
    out_tx: mpsc::UnboundedSender<ServerEvent>,
    request_id: String,
    secrets: Vec<SecretInput>,
) {
    let home = home.to_path_buf();
    tokio::spawn(async move {
        let path_var = std::env::var_os("PATH");
        let event = match stage(home, path_var.as_deref(), secrets).await {
            Ok(references) => ServerEvent::SecretsStaged {
                request_id,
                references,
            },
            Err(error) => ServerEvent::Error {
                code: "stage_secrets_failed".into(),
                message: format!("{request_id}: {error:#}"),
            },
        };
        let _ = out_tx.send(event);
    });
}

/// Stores all of `secrets` or none of them.
async fn stage(
    home: PathBuf,
    path_var: Option<&OsStr>,
    secrets: Vec<SecretInput>,
) -> Result<Vec<StagedSecretRef>> {
    if secrets.is_empty() || secrets.len() > MAX_SECRETS {
        bail!("Send between 1 and {MAX_SECRETS} secrets at a time");
    }
    for secret in &secrets {
        validate(secret)?;
    }
    // One limit for the whole request, so several slow references cannot add up past it.
    let deadline = tokio::time::Instant::now() + OP_TIMEOUT;
    let mut values = Vec::with_capacity(secrets.len());
    for secret in secrets {
        let value = match (secret.value, secret.op_ref) {
            (Some(value), _) => value,
            (None, Some(op_ref)) => read_op_ref(&home, path_var, &op_ref, deadline)
                .await
                .with_context(|| secret.name.clone())?,
            (None, None) => bail!("{} has no value", secret.name),
        };
        if value.is_empty() || value.len() > MAX_SECRET_BYTES {
            bail!("{} is empty or larger than 64 KB", secret.name);
        }
        values.push((secret.name, value));
    }
    tokio::task::spawn_blocking(move || store(&home, &values)).await?
}

#[cold]
#[inline(never)]
fn validate(secret: &SecretInput) -> Result<()> {
    if !is_valid_secret_name(&secret.name) {
        bail!("Secret names use letters, digits, _ and -, up to 64 characters");
    }
    match (&secret.value, &secret.op_ref) {
        (Some(_), None) => Ok(()),
        (None, Some(op_ref)) if is_valid_op_ref(op_ref) => Ok(()),
        (None, Some(_)) => bail!(
            "{}: write the 1Password reference as op://vault/item/field, with IDs for names that have spaces",
            secret.name
        ),
        _ => bail!(
            "{} needs either a value or a 1Password reference",
            secret.name
        ),
    }
}

#[cold]
#[inline(never)]
fn store(home: &Path, values: &[(String, String)]) -> Result<Vec<StagedSecretRef>> {
    let dir = home.join(SECRETS_DIR);
    sweep_expired(&dir, SystemTime::now());
    let now = u64::try_from(now_ms()).unwrap_or_default();
    let expires_at_ms = now + SECRET_TTL.as_millis() as u64;
    let mut references: Vec<StagedSecretRef> = Vec::with_capacity(values.len());
    for (name, value) in values {
        let path = dir.join(format!("{name}-{}.secret", random_id()));
        // Creates the folder as 0700 and the file as 0600 before the first byte is written.
        if let Err(error) = write_text_atomic(&path, value) {
            for stored in &references {
                let _ = fs::remove_file(&stored.path);
            }
            return Err(error.context(format!("Could not store {name}")));
        }
        references.push(StagedSecretRef {
            name: name.clone(),
            path: path.display().to_string(),
            expires_at_ms,
        });
    }
    Ok(references)
}

#[cold]
#[inline(never)]
fn sweep_expired(dir: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let expired = entry
            .metadata()
            .ok()
            .filter(|meta| meta.is_file())
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= SECRET_TTL);
        if expired {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// 128 bits from the standard library's randomly seeded hasher, enough for a unique file name.
fn random_id() -> String {
    let half = || RandomState::new().hash_one(now_ms());
    format!("{:016x}{:016x}", half(), half())
}

/// Reads one secret with the host's own 1Password CLI. The reference is a single argument, never
/// part of a shell command.
async fn read_op_ref(
    home: &Path,
    path_var: Option<&OsStr>,
    op_ref: &str,
    deadline: tokio::time::Instant,
) -> Result<String> {
    let Some(op) = resolve_binary_with_path(home, path_var, "op") else {
        bail!(
            "the 1Password CLI (op) is not installed on this server. Install it there, then try again"
        );
    };
    let mut command = tokio::process::Command::new(op);
    command
        .args(["read", "--", op_ref])
        // The daemon's own input carries requests, so the child must not read it.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::process::platform::apply_no_window(&mut command);
    let output = tokio::time::timeout_at(deadline, command.output())
        .await
        .ok()
        .context("1Password did not answer in time. Unlock it on this server, then try again")?
        .context("the 1Password CLI (op) could not be started")?;
    if !output.status.success() {
        bail!(op_failure(&String::from_utf8_lossy(&output.stderr)));
    }
    let Ok(value) = String::from_utf8(output.stdout) else {
        bail!("1Password returned a file that is not text");
    };
    let value = value.strip_suffix('\n').unwrap_or(&value);
    Ok(value.strip_suffix('\r').unwrap_or(value).to_string())
}

#[cold]
#[inline(never)]
fn op_failure(stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    let signed_out = [
        "signed in",
        "sign in",
        "signin",
        "no account",
        "session expired",
        "authoriz",
        "authenticat",
    ]
    .iter()
    .any(|hint| lower.contains(hint));
    if signed_out {
        return "1Password is signed out on this server. Run `op signin` there, then try again"
            .into();
    }
    let reason: String = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no reason given")
        .chars()
        .take(200)
        .collect();
    format!("1Password could not read this reference: {reason}")
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
