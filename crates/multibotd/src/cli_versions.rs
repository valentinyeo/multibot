//! Installed and newest known versions of the harness CLIs on this host.
//!
//! A reply never waits for a CLI: it carries the on-disk cache, and a stale cache is refreshed in
//! the background. Everything here is cold so the daemon's hot pages stay small.

use multibot_proto::{AgentKind, CliVersionInfo, ServerEvent, parse_cli_version};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

const CACHE_FILE: &str = "cli-versions-cache.json";
const CACHE_MAX_BYTES: u64 = 64 * 1024;
const LOCAL_TTL_MS: i64 = 30 * 60 * 1000;
const UPSTREAM_TTL_MS: i64 = 6 * 60 * 60 * 1000;
const LOCAL_TIMEOUT: Duration = Duration::from_secs(3);
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);
const VERSION_MAX_BYTES: u64 = 4 * 1024;
/// A package's tag list; Codex tags every platform build and already lists 18 KB.
const TAGS_MAX_BYTES: u64 = 256 * 1024;

const PROBED_AGENTS: [AgentKind; 4] = [
    AgentKind::Claude,
    AgentKind::Antigravity,
    AgentKind::Codex,
    AgentKind::Pi,
];
/// Harnesses published on the public npm registry.
const NPM_PACKAGES: [(AgentKind, &str); 2] = [
    (AgentKind::Codex, "@openai/codex"),
    (AgentKind::Pi, "@earendil-works/pi-coding-agent"),
];

/// At most one background refresh runs across concurrent harness requests.
static REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CliVersionsCache {
    #[serde(default)]
    probed_at_ms: i64,
    #[serde(default)]
    upstream_checked_at_ms: i64,
    #[serde(default)]
    versions: BTreeMap<AgentKind, CliVersionInfo>,
}

/// Clears the in-flight flag even when a refresh panics.
struct RefreshGuard;

impl Drop for RefreshGuard {
    #[cold]
    #[inline(never)]
    fn drop(&mut self) {
        REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

/// Answers `ListHarnesses` at once from the cache, then sends a second event if a background
/// refresh finds different versions.
#[cold]
#[inline(never)]
pub(crate) fn reply_harnesses(home: &Path, out_tx: &UnboundedSender<ServerEvent>) {
    let choices = crate::continuity::harnesses(home);
    let models = crate::continuity::models(home);
    let cache = load_cache(home);
    let _ = out_tx.send(ServerEvent::Harnesses {
        choices: choices.clone(),
        models: models.clone(),
        cli_versions: cache.versions.clone(),
    });
    if is_fresh(cache.probed_at_ms, crate::providers::now_ms(), LOCAL_TTL_MS)
        || refresh_disabled()
        || REFRESH_IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let guard = RefreshGuard;
    let home = home.to_path_buf();
    let out_tx = out_tx.clone();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let path_var = std::env::var_os("PATH");
        let refreshed = refresh(
            &home,
            path_var.as_deref(),
            cache.clone(),
            crate::providers::now_ms(),
        );
        let _ = save_cache(&home, &refreshed);
        if refreshed.versions != cache.versions {
            let _ = out_tx.send(ServerEvent::Harnesses {
                choices,
                models,
                cli_versions: refreshed.versions,
            });
        }
    });
}

/// Tests never spawn the real CLIs, and `MULTIBOT_DISABLE_CLI_VERSIONS=1` opts a host out.
#[cold]
#[inline(never)]
fn refresh_disabled() -> bool {
    cfg!(test)
        || std::env::var_os("MULTIBOT_DISABLE_CLI_VERSIONS").is_some_and(|value| value == "1")
        || std::env::var_os("CARGO_TARGET_TMPDIR").is_some()
}

#[cold]
#[inline(never)]
fn is_fresh(checked_at_ms: i64, now_ms: i64, ttl_ms: i64) -> bool {
    checked_at_ms > 0 && (0..ttl_ms).contains(&now_ms.saturating_sub(checked_at_ms))
}

#[cold]
#[inline(never)]
fn cache_path(home: &Path) -> PathBuf {
    home.join(".multibot").join(CACHE_FILE)
}

/// A missing, oversized or corrupt cache reads as an empty, stale one.
#[cold]
#[inline(never)]
fn load_cache(home: &Path) -> CliVersionsCache {
    let Ok(file) = std::fs::File::open(cache_path(home)) else {
        return CliVersionsCache::default();
    };
    let mut raw = Vec::new();
    if file
        .take(CACHE_MAX_BYTES + 1)
        .read_to_end(&mut raw)
        .is_err()
        || raw.len() as u64 > CACHE_MAX_BYTES
    {
        return CliVersionsCache::default();
    }
    serde_json::from_slice(&raw).unwrap_or_default()
}

/// Writes through a temp file so a crash never leaves half-written JSON.
#[cold]
#[inline(never)]
fn save_cache(home: &Path, cache: &CliVersionsCache) -> std::io::Result<()> {
    let raw = serde_json::to_vec(cache)?;
    std::fs::create_dir_all(home.join(".multibot"))?;
    let path = cache_path(home);
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let written = std::fs::File::create(&tmp)
        .and_then(|mut file| file.write_all(&raw).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Probes the local CLIs, and the registry when its own, longer TTL has passed. Whatever could
/// not be checked keeps its previous value; a CLI that is gone is dropped.
#[cold]
#[inline(never)]
fn refresh(
    home: &Path,
    path_var: Option<&OsStr>,
    previous: CliVersionsCache,
    now_ms: i64,
) -> CliVersionsCache {
    let mut known = previous.versions;
    let mut versions = BTreeMap::new();
    for (agent, installed) in probe_installed_cli_versions(home, path_var) {
        let info = match (installed, known.remove(&agent)) {
            (Some(installed), known) => CliVersionInfo {
                installed,
                latest: known.and_then(|info| info.latest),
            },
            (None, Some(known)) => known,
            (None, None) => continue,
        };
        versions.insert(agent, info);
    }
    let mut upstream_checked_at_ms = previous.upstream_checked_at_ms;
    if !is_fresh(upstream_checked_at_ms, now_ms, UPSTREAM_TTL_MS) {
        for (agent, latest) in probe_upstream_latest_versions(home, path_var, &versions) {
            if let Some(info) = versions.get_mut(&agent) {
                info.latest = Some(latest);
                // Stamped only on success, so an offline host retries with the next local probe.
                upstream_checked_at_ms = now_ms;
            }
        }
    }
    CliVersionsCache {
        probed_at_ms: now_ms,
        upstream_checked_at_ms,
        versions,
    }
}

/// Every harness CLI present on this host. `None` means it is installed but did not answer.
#[cold]
#[inline(never)]
fn probe_installed_cli_versions(
    home: &Path,
    path_var: Option<&OsStr>,
) -> BTreeMap<AgentKind, Option<String>> {
    let mut found = BTreeMap::new();
    for agent in PROBED_AGENTS {
        if let Some(name) = crate::process::agent_binary_name(agent)
            && let Some(bin) = crate::process::resolve_binary_with_path(home, path_var, name)
        {
            found.insert(agent, probe_version(&bin, home, LOCAL_TIMEOUT));
        }
    }
    found
}

#[cold]
#[inline(never)]
fn probe_version(bin: &Path, home: &Path, timeout: Duration) -> Option<String> {
    run_and_parse(
        bin,
        home,
        &["--version"],
        timeout,
        VERSION_MAX_BYTES,
        parse_cli_version,
    )
}

/// Newest published versions of the installed npm harnesses. Offline or without npm it is empty.
/// `npm view` downloads the whole package history (24 MB for Codex), so this lists the tags.
#[cold]
#[inline(never)]
fn probe_upstream_latest_versions(
    home: &Path,
    path_var: Option<&OsStr>,
    installed: &BTreeMap<AgentKind, CliVersionInfo>,
) -> BTreeMap<AgentKind, String> {
    let mut latest = BTreeMap::new();
    let Some(npm) = crate::process::resolve_binary_with_path(home, path_var, "npm") else {
        return latest;
    };
    for (agent, package) in NPM_PACKAGES {
        if installed.contains_key(&agent)
            && let Some(version) = run_and_parse(
                &npm,
                home,
                &["dist-tag", "ls", package],
                UPSTREAM_TIMEOUT,
                TAGS_MAX_BYTES,
                parse_latest_tag,
            )
        {
            latest.insert(agent, version);
        }
    }
    latest
}

/// The version on the `latest: x.y.z` line of `npm dist-tag ls`.
#[cold]
#[inline(never)]
fn parse_latest_tag(raw: &str) -> Option<String> {
    raw.lines()
        .find_map(|line| line.strip_prefix("latest: "))
        .and_then(parse_cli_version)
}

/// Runs one short command and parses the version it prints. Failure or timeout gives `None`.
#[cold]
#[inline(never)]
fn run_and_parse(
    bin: &Path,
    home: &Path,
    args: &[&str],
    timeout: Duration,
    max_bytes: u64,
    parse: fn(&str) -> Option<String>,
) -> Option<String> {
    let mut command = Command::new(bin);
    crate::process::platform::apply_no_window_std(&mut command);
    let mut child = command
        .args(args)
        .current_dir(home)
        .env("NO_COLOR", "1")
        .env("NPM_CONFIG_UPDATE_NOTIFIER", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let stdout = read_bounded(child.stdout.take(), max_bytes);
    let stderr = read_bounded(child.stderr.take(), max_bytes);
    let deadline = Instant::now() + timeout;
    let succeeded = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    if !succeeded {
        return None;
    }
    [stdout, stderr].into_iter().flatten().find_map(|output| {
        let raw = output.recv_timeout(Duration::from_secs(1)).ok()?;
        parse(&String::from_utf8_lossy(&raw))
    })
}

/// Reads one pipe on a detached thread. It is never joined: a wrapper script's surviving child
/// can hold the pipe open long after the wrapper itself was killed.
#[cold]
#[inline(never)]
fn read_bounded<R: Read + Send + 'static>(
    pipe: Option<R>,
    max_bytes: u64,
) -> Option<Receiver<Vec<u8>>> {
    let pipe = pipe?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("cli-version".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut raw = Vec::new();
            let _ = pipe.take(max_bytes).read_to_end(&mut raw);
            let _ = tx.send(raw);
        })
        .ok()?;
    Some(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(label: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "multibot-cli-versions-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("bin")).unwrap();
        home
    }

    /// Installs a fake CLI in `<home>/bin`, which every test puts first on `PATH`.
    fn stub(home: &Path, name: &str, unix: &str, windows: &str) -> PathBuf {
        let (file, body) = if cfg!(windows) {
            (format!("{name}.cmd"), format!("@echo off\r\n{windows}\r\n"))
        } else {
            (name.to_string(), format!("#!/bin/sh\n{unix}\n"))
        };
        let path = home.join("bin").join(file);
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn info(installed: &str, latest: Option<&str>) -> CliVersionInfo {
        CliVersionInfo {
            installed: installed.into(),
            latest: latest.map(Into::into),
        }
    }

    #[test]
    fn cache_round_trips_and_rejects_corrupt_or_oversized_files() {
        let home = temp_home("cache");
        assert_eq!(load_cache(&home), CliVersionsCache::default());
        let cache = CliVersionsCache {
            probed_at_ms: 1_000,
            upstream_checked_at_ms: 500,
            versions: [
                (AgentKind::Claude, info("2.1.358", None)),
                (AgentKind::Codex, info("0.160.0", Some("0.180.0"))),
            ]
            .into(),
        };
        save_cache(&home, &cache).unwrap();
        assert_eq!(load_cache(&home), cache);
        let files = std::fs::read_dir(home.join(".multibot")).unwrap().count();
        assert_eq!(files, 1, "the temp file must be renamed away");

        std::fs::write(cache_path(&home), b"{not json").unwrap();
        assert_eq!(load_cache(&home), CliVersionsCache::default());

        let mut oversized = serde_json::to_vec(&cache).unwrap();
        oversized.resize(CACHE_MAX_BYTES as usize + 1, b' ');
        std::fs::write(cache_path(&home), oversized).unwrap();
        assert_eq!(load_cache(&home), CliVersionsCache::default());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn freshness_ends_at_the_ttl_and_rejects_future_or_unset_stamps() {
        let checked = 1_000_000;
        assert!(is_fresh(checked, checked, LOCAL_TTL_MS));
        assert!(is_fresh(checked, checked + LOCAL_TTL_MS - 1, LOCAL_TTL_MS));
        assert!(!is_fresh(checked, checked + LOCAL_TTL_MS, LOCAL_TTL_MS));
        assert!(!is_fresh(checked, checked - 1, LOCAL_TTL_MS));
        assert!(!is_fresh(0, 1, LOCAL_TTL_MS));
    }

    #[test]
    fn refresh_probes_installed_clis_and_the_registry() {
        let home = temp_home("refresh");
        stub(
            &home,
            "claude",
            "echo '2.1.358 (Claude Code)'",
            "echo 2.1.358 (Claude Code)",
        );
        stub(
            &home,
            "codex",
            "echo 'codex-cli 0.160.0'",
            "echo codex-cli 0.160.0",
        );
        stub(
            &home,
            "npm",
            "echo 'alpha: 0.181.0-alpha.1'\necho 'latest: 0.180.0'",
            "echo alpha: 0.181.0-alpha.1\r\necho latest: 0.180.0",
        );
        let bin = home.join("bin");
        let now = UPSTREAM_TTL_MS * 2;
        let cache = refresh(
            &home,
            Some(bin.as_os_str()),
            CliVersionsCache::default(),
            now,
        );
        assert_eq!(
            cache,
            CliVersionsCache {
                probed_at_ms: now,
                upstream_checked_at_ms: now,
                versions: [
                    (AgentKind::Claude, info("2.1.358", None)),
                    (AgentKind::Codex, info("0.160.0", Some("0.180.0"))),
                ]
                .into(),
            }
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn refresh_keeps_what_it_could_not_check_and_drops_removed_clis() {
        let home = temp_home("offline");
        stub(&home, "claude", "exit 1", "exit /b 1");
        stub(
            &home,
            "codex",
            "echo 'codex-cli 0.170.0'",
            "echo codex-cli 0.170.0",
        );
        stub(&home, "npm", "exit 1", "exit /b 1");
        let bin = home.join("bin");
        let previous = CliVersionsCache {
            probed_at_ms: 1,
            upstream_checked_at_ms: 1,
            versions: [
                (AgentKind::Claude, info("2.1.358", None)),
                (AgentKind::Codex, info("0.160.0", Some("0.180.0"))),
                (AgentKind::Pi, info("1.12.0", None)),
            ]
            .into(),
        };
        let now = UPSTREAM_TTL_MS * 2;
        let cache = refresh(&home, Some(bin.as_os_str()), previous, now);
        assert_eq!(
            cache,
            CliVersionsCache {
                probed_at_ms: now,
                upstream_checked_at_ms: 1,
                versions: [
                    (AgentKind::Claude, info("2.1.358", None)),
                    (AgentKind::Codex, info("0.170.0", Some("0.180.0"))),
                ]
                .into(),
            }
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_cli_is_abandoned_even_when_its_child_keeps_the_pipe() {
        let home = temp_home("hung");
        let bin = stub(&home, "claude", "sleep 5\necho 1.2.3", "");
        let started = Instant::now();
        assert_eq!(probe_version(&bin, &home, Duration::from_millis(200)), None);
        assert!(started.elapsed() < Duration::from_secs(4));
        std::fs::remove_dir_all(home).unwrap();
    }
}
