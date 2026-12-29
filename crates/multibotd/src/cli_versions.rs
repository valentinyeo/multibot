//! Installed and newest known versions of the harness CLIs on this host.
//!
//! A reply never waits for a CLI: it carries the on-disk cache, and a stale cache is refreshed in
//! the background. Every six hours that refresh also updates the CLIs, so no host needs a timer of
//! its own. Everything here is cold so the daemon's hot pages stay small.

use multibot_proto::{AgentKind, CliVersionInfo, ServerEvent, is_newer_semver, parse_cli_version};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

const CACHE_FILE: &str = "cli-versions-cache.json";
const AUTO_UPDATE_LOCK_FILE: &str = "cli-auto-update.lock";
const CACHE_MAX_BYTES: u64 = 64 * 1024;
const LOCAL_TTL_MS: i64 = 30 * 60 * 1000;
const UPSTREAM_TTL_MS: i64 = 6 * 60 * 60 * 1000;
const AUTO_UPDATE_TTL_MS: i64 = 6 * 60 * 60 * 1000;
const LOCAL_TIMEOUT: Duration = Duration::from_secs(3);
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);
const AUTO_UPDATE_TIMEOUT: Duration = Duration::from_secs(120);
const NPM_INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
const VERSION_MAX_BYTES: u64 = 4 * 1024;
/// A package's tag list; Codex tags every platform build and already lists 18 KB.
const TAGS_MAX_BYTES: u64 = 256 * 1024;

const PROBED_AGENTS: [AgentKind; 4] = [
    AgentKind::Claude,
    AgentKind::Antigravity,
    AgentKind::Codex,
    AgentKind::Pi,
];
/// Harnesses published on the public npm registry. The others update themselves.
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
    auto_updated_at_ms: i64,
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
/// refresh finds different versions. That one goes to `events`, so every client learns about it.
///
/// An update can take minutes, and dropping the runtime waits for its blocking tasks. The refresh
/// therefore runs on a thread of its own, which a stopping daemon leaves behind.
#[cold]
#[inline(never)]
pub(crate) fn reply_harnesses(
    home: &Path,
    out_tx: &UnboundedSender<ServerEvent>,
    events: WeakUnboundedSender<ServerEvent>,
) {
    let cache = load_cache(home);
    let _ = out_tx.send(ServerEvent::Harnesses {
        choices: crate::continuity::harnesses(home),
        models: crate::continuity::models(home),
        cli_versions: cache.versions.clone(),
    });
    let allow_auto_update = auto_update_enabled();
    if !refresh_due(&cache, crate::providers::now_ms(), allow_auto_update)
        || refresh_disabled()
        || REFRESH_IN_FLIGHT
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let guard = RefreshGuard;
    let home = home.to_path_buf();
    let work = move || {
        let _guard = guard;
        let path_var = std::env::var_os("PATH");
        let refreshed = refresh(
            &home,
            path_var.as_deref(),
            cache.clone(),
            crate::providers::now_ms(),
            allow_auto_update,
        );
        let _ = save_cache(&home, &refreshed);
        if refreshed.versions != cache.versions
            && let Some(events) = events.upgrade()
        {
            // Read again, because an update can add models and takes long enough for them to change.
            let _ = events.send(ServerEvent::Harnesses {
                choices: crate::continuity::harnesses(&home),
                models: crate::continuity::models(&home),
                cli_versions: refreshed.versions,
            });
        }
    };
    let _ = std::thread::Builder::new()
        .name("cli-refresh".into())
        .stack_size(512 * 1024)
        .spawn(work);
}

/// The versions need a new look, or the CLIs a new update pass.
#[cold]
#[inline(never)]
fn refresh_due(cache: &CliVersionsCache, now_ms: i64, allow_auto_update: bool) -> bool {
    !is_fresh(cache.probed_at_ms, now_ms, LOCAL_TTL_MS)
        || (allow_auto_update && !is_fresh(cache.auto_updated_at_ms, now_ms, AUTO_UPDATE_TTL_MS))
}

/// `MULTIBOT_DISABLE_CLI_AUTO_UPDATE=1` keeps the version checks but never updates a CLI.
#[cold]
#[inline(never)]
fn auto_update_enabled() -> bool {
    !refresh_disabled()
        && std::env::var_os("MULTIBOT_DISABLE_CLI_AUTO_UPDATE").is_none_or(|value| value != "1")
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
/// not be checked keeps its previous value; a CLI that is gone is dropped. `allow_auto_update` also
/// updates the CLIs when their last pass is six hours old.
#[cold]
#[inline(never)]
fn refresh(
    home: &Path,
    path_var: Option<&OsStr>,
    previous: CliVersionsCache,
    now_ms: i64,
    allow_auto_update: bool,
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
    let mut cache = CliVersionsCache {
        probed_at_ms: now_ms,
        upstream_checked_at_ms,
        auto_updated_at_ms: previous.auto_updated_at_ms,
        versions,
    };
    if allow_auto_update {
        auto_update(home, path_var, &mut cache);
    }
    cache
}

/// Updates every installed CLI at most once per `AUTO_UPDATE_TTL_MS` on this host, however many
/// daemons run, and puts the versions it ends up with into `cache`.
#[cold]
#[inline(never)]
fn auto_update(home: &Path, path_var: Option<&OsStr>, cache: &mut CliVersionsCache) {
    let now_ms = cache.probed_at_ms;
    if is_fresh(cache.auto_updated_at_ms, now_ms, AUTO_UPDATE_TTL_MS) {
        return;
    }
    let lock = lock_auto_update(home);
    // Another daemon may have started a pass after this cache was read.
    cache.auto_updated_at_ms = cache
        .auto_updated_at_ms
        .max(load_cache(home).auto_updated_at_ms);
    if lock.is_none() || is_fresh(cache.auto_updated_at_ms, now_ms, AUTO_UPDATE_TTL_MS) {
        return;
    }
    // Saved before the first updater runs. A daemon that stops halfway leaves its updater to finish,
    // and the next daemon must not start a second one beside it. It does probe the versions again.
    let claim = CliVersionsCache {
        probed_at_ms: 0,
        auto_updated_at_ms: now_ms,
        ..cache.clone()
    };
    if save_cache(home, &claim).is_err() {
        return;
    }
    cache.auto_updated_at_ms = now_ms;
    let npm = crate::process::resolve_binary_with_path(home, path_var, "npm");
    for agent in PROBED_AGENTS {
        let Some(bin) = crate::process::agent_binary_name(agent)
            .and_then(|name| crate::process::resolve_binary_with_path(home, path_var, name))
        else {
            continue;
        };
        let package = NPM_PACKAGES
            .iter()
            .find_map(|(npm_agent, package)| (*npm_agent == agent).then_some(*package));
        if let Some(package) = package {
            let Some(npm) = npm
                .as_deref()
                .filter(|_| npm_update_due(&bin, cache.versions.get(&agent)))
            else {
                continue;
            };
            let package = format!("{package}@latest");
            run_updater(npm, home, &["install", "-g", &package], NPM_INSTALL_TIMEOUT);
        } else {
            run_updater(&bin, home, &["update"], AUTO_UPDATE_TIMEOUT);
        }
        // Even a failed updater may have replaced the CLI, so the CLI itself has the last word.
        if let Some(installed) = probe_version(&bin, home, LOCAL_TIMEOUT) {
            let latest = cache.versions.remove(&agent).and_then(|info| info.latest);
            cache
                .versions
                .insert(agent, CliVersionInfo { installed, latest });
        }
    }
}

/// Lets one daemon at a time update this host's CLIs. `None` means another one is doing it, or the
/// lock cannot be taken. The system releases it with the file, even after a crash.
#[cold]
#[inline(never)]
fn lock_auto_update(home: &Path) -> Option<File> {
    let root = home.join(".multibot");
    std::fs::create_dir_all(&root).ok()?;
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(root.join(AUTO_UPDATE_LOCK_FILE))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// The registry has a newer version, and npm is what installed `bin`. npm never installs a `.exe`
/// launcher, so that one came from a native installer and npm would only add a second copy.
#[cold]
#[inline(never)]
fn npm_update_due(bin: &Path, info: Option<&CliVersionInfo>) -> bool {
    let native = bin
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    !native
        && info.is_some_and(|info| {
            info.latest
                .as_deref()
                .is_some_and(|latest| is_newer_semver(&info.installed, latest))
        })
}

/// Runs one updater to its exit, and kills everything it started once `timeout` has passed. Its
/// output goes nowhere, so it can finish even when this daemon stops first.
#[cold]
#[inline(never)]
fn run_updater(bin: &Path, home: &Path, args: &[&str], timeout: Duration) {
    let mut command = Command::new(bin);
    crate::process::platform::apply_no_window_std(&mut command);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let Ok(mut child) = command
        .args(args)
        .current_dir(home)
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NPM_CONFIG_UPDATE_NOTIFIER", "false")
        .env("NPM_CONFIG_FUND", "false")
        .env("NPM_CONFIG_AUDIT", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = Instant::now() + timeout;
    while let Ok(None) = child.try_wait() {
        if Instant::now() >= deadline {
            crate::host_helper::runner::kill_tree(&mut child);
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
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
            auto_updated_at_ms: 250,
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
            false,
        );
        assert_eq!(
            cache,
            CliVersionsCache {
                probed_at_ms: now,
                upstream_checked_at_ms: now,
                auto_updated_at_ms: 0,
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
            auto_updated_at_ms: 1,
            versions: [
                (AgentKind::Claude, info("2.1.358", None)),
                (AgentKind::Codex, info("0.160.0", Some("0.180.0"))),
                (AgentKind::Pi, info("1.12.0", None)),
            ]
            .into(),
        };
        let now = UPSTREAM_TTL_MS * 2;
        let cache = refresh(&home, Some(bin.as_os_str()), previous, now, false);
        assert_eq!(
            cache,
            CliVersionsCache {
                probed_at_ms: now,
                upstream_checked_at_ms: 1,
                auto_updated_at_ms: 1,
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

    const NOW: i64 = AUTO_UPDATE_TTL_MS * 2;

    fn versions<const N: usize>(
        known: [(AgentKind, CliVersionInfo); N],
    ) -> BTreeMap<AgentKind, CliVersionInfo> {
        known.into()
    }

    /// A CLI whose version lives in `<home>/<name>.ver`, and whose `update` changes it to `updated`.
    fn self_updating_stub(home: &Path, name: &str, installed: &str, updated: &str) {
        std::fs::write(home.join(format!("{name}.ver")), installed).unwrap();
        stub(
            home,
            name,
            &format!(
                "if [ \"$1\" = update ]; then echo {updated} > {name}.ver; else cat {name}.ver; fi"
            ),
            &format!(
                "if \"%~1\"==\"update\" (\r\n>{name}.ver echo {updated}\r\n) else (\r\ntype {name}.ver\r\n)"
            ),
        );
    }

    /// An npm whose registry has Codex 0.180.0, and which logs and performs each install.
    fn npm_stub(home: &Path) {
        stub(
            home,
            "npm",
            "if [ \"$1\" = install ]; then echo \"$@\" >> npm-install.log; echo 0.180.0 > codex.ver; else echo 'latest: 0.180.0'; fi",
            "if \"%~1\"==\"install\" (\r\n>>npm-install.log echo %*\r\n>codex.ver echo 0.180.0\r\n) else (\r\necho latest: 0.180.0\r\n)",
        );
    }

    fn refresh_and_update(home: &Path, previous: CliVersionsCache, now: i64) -> CliVersionsCache {
        let bin = home.join("bin");
        refresh(home, Some(bin.as_os_str()), previous, now, true)
    }

    #[test]
    fn auto_update_runs_the_self_updaters_and_reports_the_new_versions() {
        let home = temp_home("self-update");
        self_updating_stub(&home, "agy", "1.6.0", "1.6.5");
        self_updating_stub(&home, "claude", "2.1.350", "2.1.358");
        let cache = refresh_and_update(&home, CliVersionsCache::default(), NOW);
        assert_eq!(
            cache.versions,
            versions([
                (AgentKind::Claude, info("2.1.358", None)),
                (AgentKind::Antigravity, info("1.6.5", None)),
            ])
        );
        assert_eq!(cache.auto_updated_at_ms, NOW);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn auto_update_installs_an_npm_cli_only_when_the_registry_is_newer() {
        for (installed, expected, installs) in [
            (
                "0.160.0",
                "0.180.0",
                Some("install -g @openai/codex@latest"),
            ),
            ("0.180.0", "0.180.0", None),
            ("0.181.0", "0.181.0", None),
        ] {
            let home = temp_home(&format!("npm-{installed}"));
            self_updating_stub(&home, "codex", installed, "9.9.9");
            npm_stub(&home);
            let cache = refresh_and_update(&home, CliVersionsCache::default(), NOW);
            assert_eq!(
                cache.versions,
                versions([(AgentKind::Codex, info(expected, Some("0.180.0")))])
            );
            let log = std::fs::read_to_string(home.join("npm-install.log")).ok();
            assert_eq!(log.as_deref().map(str::trim), installs, "from {installed}");
            std::fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn npm_leaves_unknown_versions_and_native_installs_alone() {
        let outdated = info("0.160.0", Some("0.180.0"));
        assert!(npm_update_due(Path::new("codex"), Some(&outdated)));
        assert!(npm_update_due(Path::new("codex.cmd"), Some(&outdated)));
        assert!(!npm_update_due(Path::new("codex.EXE"), Some(&outdated)));
        assert!(!npm_update_due(
            Path::new("codex"),
            Some(&info("0.160.0", None))
        ));
        assert!(!npm_update_due(Path::new("codex"), None));
    }

    #[test]
    fn auto_update_waits_six_hours_between_passes() {
        let home = temp_home("throttle");
        self_updating_stub(&home, "agy", "1.6.0", "1.6.5");
        let previous = CliVersionsCache {
            probed_at_ms: 1,
            auto_updated_at_ms: NOW,
            ..Default::default()
        };
        let early = NOW + AUTO_UPDATE_TTL_MS - 1;
        let cache = refresh_and_update(&home, previous.clone(), early);
        assert_eq!(cache.versions[&AgentKind::Antigravity], info("1.6.0", None));
        assert_eq!(cache.auto_updated_at_ms, NOW);

        // The same holds for a pass that another daemon recorded after this one read its cache.
        save_cache(&home, &previous).unwrap();
        let cache = refresh_and_update(&home, CliVersionsCache::default(), early);
        assert_eq!(cache.versions[&AgentKind::Antigravity], info("1.6.0", None));
        assert_eq!(cache.auto_updated_at_ms, NOW);

        let cache = refresh_and_update(&home, previous, early + 1);
        assert_eq!(cache.versions[&AgentKind::Antigravity], info("1.6.5", None));
        assert_eq!(cache.auto_updated_at_ms, early + 1);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_due_update_pass_triggers_a_refresh_even_when_the_versions_are_fresh() {
        let mut cache = CliVersionsCache {
            probed_at_ms: NOW,
            ..Default::default()
        };
        assert!(refresh_due(&cache, NOW, true));
        assert!(!refresh_due(&cache, NOW, false));
        cache.auto_updated_at_ms = NOW;
        assert!(!refresh_due(&cache, NOW, true));
        assert!(refresh_due(&cache, NOW + LOCAL_TTL_MS, true));
    }

    #[test]
    fn auto_update_skips_while_another_daemon_holds_the_lock() {
        let home = temp_home("locked");
        self_updating_stub(&home, "agy", "1.6.0", "1.6.5");
        std::fs::create_dir_all(home.join(".multibot")).unwrap();
        let held = File::create(home.join(".multibot").join(AUTO_UPDATE_LOCK_FILE)).unwrap();
        held.try_lock().unwrap();
        let cache = refresh_and_update(&home, CliVersionsCache::default(), NOW);
        assert_eq!(cache.versions[&AgentKind::Antigravity], info("1.6.0", None));
        assert_eq!(cache.auto_updated_at_ms, 0);

        drop(held);
        let cache = refresh_and_update(&home, cache, NOW);
        assert_eq!(cache.versions[&AgentKind::Antigravity], info("1.6.5", None));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_cache_from_an_older_daemon_has_never_been_auto_updated() {
        let home = temp_home("old-cache");
        std::fs::create_dir_all(home.join(".multibot")).unwrap();
        std::fs::write(
            cache_path(&home),
            r#"{"probed_at_ms":7,"upstream_checked_at_ms":5,"versions":{"antigravity":{"installed":"1.6.0"}}}"#,
        )
        .unwrap();
        assert_eq!(
            load_cache(&home),
            CliVersionsCache {
                probed_at_ms: 7,
                upstream_checked_at_ms: 5,
                auto_updated_at_ms: 0,
                versions: [(AgentKind::Antigravity, info("1.6.0", None))].into(),
            }
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_failing_updater_keeps_the_installed_version() {
        let home = temp_home("failing");
        for (name, version) in [("claude", "2.1.350"), ("codex", "0.160.0")] {
            stub(
                &home,
                name,
                &format!("[ \"$1\" = update ] && exit 1\necho {version}"),
                &format!("if \"%~1\"==\"update\" exit /b 1\r\necho {version}"),
            );
        }
        stub(
            &home,
            "npm",
            "[ \"$1\" = install ] && exit 1\necho 'latest: 0.180.0'",
            "if \"%~1\"==\"install\" exit /b 1\r\necho latest: 0.180.0",
        );
        let cache = refresh_and_update(&home, CliVersionsCache::default(), NOW);
        assert_eq!(
            cache.versions,
            versions([
                (AgentKind::Claude, info("2.1.350", None)),
                (AgentKind::Codex, info("0.160.0", Some("0.180.0"))),
            ])
        );
        // Stamped, so a broken updater waits for the next pass instead of running on every request.
        assert_eq!(cache.auto_updated_at_ms, NOW);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_updater_is_killed_with_everything_it_started() {
        let home = temp_home("hung-updater");
        let bin = stub(
            &home,
            "agy",
            "(sleep 2; echo late > late.marker) &\nwait",
            "",
        );
        let started = Instant::now();
        run_updater(&bin, &home, &["update"], Duration::from_millis(200));
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!home.join("late.marker").exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}
