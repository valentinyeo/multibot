//! Subscription quotas of the Claude, Codex and Antigravity accounts signed in on this host.
//!
//! Antigravity prints them on request, Codex writes them into its rollouts, and Claude sends them
//! while it replies. Nothing here talks to a provider's API or reads a token. Everything is cold,
//! so the daemon's hot pages stay small.

use anyhow::Result;
use multibot_proto::{AgentKind, ProviderQuotaSnapshot, QuotaWindow, QuotaWindowKind, ServerEvent};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc::UnboundedSender;

const CACHE_FILE: &str = "usage-limits.json";
const CACHE_LOCK_FILE: &str = "usage-limits.lock";
const CONFIG_FILE: &str = "usage-limits-config.json";
const CACHE_MAX_BYTES: u64 = 256 * 1024;
const CACHE_TTL_MS: u64 = 60 * 1000;
/// Claude repeats its limits with every reply. Unchanged ones are written at most this often.
const CLAUDE_REPEAT_MS: u64 = 60 * 1000;
/// Longer than any window Claude reports, so an account nobody uses any more disappears.
const CLAUDE_KEEP_MS: u64 = 8 * 24 * 60 * 60 * 1000;
const AGY_TIMEOUT: Duration = Duration::from_secs(8);
const AGY_MAX_BYTES: u64 = 16 * 1024;
const TAIL_BYTES: u64 = 64 * 1024;
const MAX_TRANSCRIPTS: usize = 6;
const ROLLOUT_CANDIDATES: usize = 40;
const DISABLED_MESSAGE: &str = "Agent usage limits visibility is disabled in Multibot Settings.";

/// One probe at a time. A request that waited reuses the result it waited for.
static PROBE: Mutex<()> = Mutex::new(());
/// Guards the cache file between threads, and with it the temp file name they share.
static CACHE_WRITE: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, Deserialize)]
struct UsageLimitsCache {
    #[serde(default)]
    probed_at_ms: u64,
    #[serde(default)]
    snapshots: Vec<ProviderQuotaSnapshot>,
}

#[derive(Debug, Default, serde::Serialize, Deserialize)]
struct UsageLimitsConfig {
    #[serde(default)]
    allow_agents: bool,
}

#[cold]
#[inline(never)]
fn now_ms() -> u64 {
    crate::providers::now_ms().max(0) as u64
}

/// Sends this host's quotas to one client.
///
/// `agy usage` takes seconds, so the work gets a thread of its own. The disk lane would hold up
/// session lists. A stale cache is sent first, unless the user asked for new numbers.
#[cold]
#[inline(never)]
pub(crate) fn reply_in_background(
    home: &Path,
    hostname: &str,
    out_tx: UnboundedSender<ServerEvent>,
    refresh: bool,
) {
    let home = home.to_path_buf();
    let host_label = Some(hostname.to_string());
    let event = move |snapshots| ServerEvent::UsageLimits {
        host_label: host_label.clone(),
        snapshots,
    };
    let empty = event(Vec::new());
    let tx = out_tx.clone();
    let work = move || {
        if !refresh {
            let cache = load_cache(&home);
            let now = now_ms();
            if !cache.snapshots.is_empty() && !is_fresh(&cache, now, now) {
                let _ = tx.send(event(as_of(cache.snapshots, now)));
            }
        }
        let path_var = std::env::var_os("PATH");
        let _ = tx.send(event(collect(&home, path_var.as_deref(), refresh)));
    };
    let spawned = std::thread::Builder::new()
        .name("usage-limits".into())
        .stack_size(512 * 1024)
        .spawn(work);
    if spawned.is_err() {
        let _ = out_tx.send(empty);
    }
}

/// `multibotd usage-limits [--json] [--force]`.
#[cold]
#[inline(never)]
pub(crate) fn cli(args: &[String]) -> Result<()> {
    let (mut json, mut force) = (false, false);
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "--force" => force = true,
            _ => anyhow::bail!("Usage: multibotd usage-limits [--json] [--force]"),
        }
    }
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot find the home folder"))?;
    let allowed = std::env::var_os("MULTIBOT_ALLOW_AGENT_USAGE_LIMITS");
    if !force && !agents_allowed(&home, allowed.as_deref()) {
        anyhow::bail!(DISABLED_MESSAGE);
    }
    let path_var = std::env::var_os("PATH");
    let snapshots = collect(&home, path_var.as_deref(), false);
    if json {
        let report = serde_json::json!({ "snapshots": snapshots });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", format_table(&snapshots));
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn agents_allowed(home: &Path, env: Option<&OsStr>) -> bool {
    env.is_some_and(|value| value == "1")
        || read_json::<UsageLimitsConfig>(&state_path(home, CONFIG_FILE)).allow_agents
}

/// Remembers whether agents on this host may read the quotas.
#[cold]
#[inline(never)]
pub(crate) fn set_agent_visibility(home: &Path, allow_agents: bool) {
    // Every connecting desktop repeats its setting, so an unchanged one costs no write.
    if agents_allowed(home, None) == allow_agents {
        return;
    }
    let path = state_path(home, CONFIG_FILE);
    let saved = std::fs::create_dir_all(home.join(".multibot"))
        .map_err(anyhow::Error::from)
        .and_then(|()| Ok(serde_json::to_vec(&UsageLimitsConfig { allow_agents })?))
        .and_then(|wire| crate::peers::write_atomic(&path, &wire));
    if let Err(error) = saved {
        eprintln!("Cannot save the agent usage limits setting: {error:#}");
    }
}

#[cold]
#[inline(never)]
fn format_table(snapshots: &[ProviderQuotaSnapshot]) -> String {
    use std::fmt::Write as _;
    if snapshots.is_empty() {
        return "No subscription limits found on this host.\n".into();
    }
    let mut out = String::new();
    for quota in snapshots {
        let mut name = quota.agent.label().to_string();
        if quota.pool_label != name {
            let _ = write!(name, " / {}", quota.pool_label);
        }
        for window in &quota.windows {
            let resets = window
                .resets_at_ms
                .and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64))
                .map(|at| {
                    let local = at.with_timezone(&chrono::Local);
                    format!("resets {}", local.format("%Y-%m-%d %H:%M"))
                })
                .or_else(|| window.resets_text.clone())
                .unwrap_or_default();
            let line = format!(
                "{name:<36} {:<10} {:>3.0}% left  {resets}",
                window.label, window.remaining_percent
            );
            let _ = writeln!(out, "{}", line.trim_end());
        }
        if let Some(error) = &quota.error {
            let _ = writeln!(out, "{name:<36} {error}");
        }
    }
    out
}

/// This host's quotas, from the cache when it is under a minute old.
#[cold]
#[inline(never)]
fn collect(home: &Path, path_var: Option<&OsStr>, refresh: bool) -> Vec<ProviderQuotaSnapshot> {
    let asked_at = now_ms();
    let _probe = PROBE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cache = load_cache(home);
    // A probe that finished while this one waited is new enough even for a refresh.
    let new_enough = !refresh || cache.probed_at_ms >= asked_at;
    if new_enough && is_fresh(&cache, asked_at, now_ms()) {
        return as_of(cache.snapshots, now_ms());
    }
    let known_claude = cache
        .snapshots
        .iter()
        .any(|known| known.agent == AgentKind::Claude);
    let found = Found {
        agy: read_agy(home, path_var),
        codex: read_codex(home),
        claude: if known_claude {
            Vec::new()
        } else {
            read_claude_transcripts(home)
        },
    };
    match update_cache(home, |cache| found.apply(cache, now_ms())) {
        Ok(updated) => cache = updated,
        Err(error) => {
            eprintln!("Cannot save the usage limits: {error:#}");
            found.apply(&mut cache, now_ms());
        }
    }
    as_of(cache.snapshots, now_ms())
}

#[cold]
#[inline(never)]
fn is_fresh(cache: &UsageLimitsCache, asked_at: u64, now: u64) -> bool {
    // The upper bound drops a stamp from before the clock was set back.
    (asked_at.saturating_sub(CACHE_TTL_MS)..=now).contains(&cache.probed_at_ms)
}

#[cold]
#[inline(never)]
fn as_of(mut snapshots: Vec<ProviderQuotaSnapshot>, now: u64) -> Vec<ProviderQuotaSnapshot> {
    for quota in &mut snapshots {
        let windows = std::mem::take(&mut quota.windows);
        quota.windows = windows.into_iter().map(|w| w.as_of(now)).collect();
    }
    snapshots.sort_by_key(|quota| quota.agent);
    snapshots
}

enum AgyReading {
    NotInstalled,
    Failed,
    Read(Vec<ProviderQuotaSnapshot>),
}

/// What one probe found, applied to the cache as it is by then: Claude may have reported meanwhile.
struct Found {
    agy: AgyReading,
    codex: Vec<ProviderQuotaSnapshot>,
    claude: Vec<ProviderQuotaSnapshot>,
}

impl Found {
    #[cold]
    #[inline(never)]
    fn apply(&self, cache: &mut UsageLimitsCache, now: u64) {
        let known = &mut cache.snapshots;
        match &self.agy {
            AgyReading::NotInstalled => known.retain(|s| s.agent != AgentKind::Antigravity),
            AgyReading::Read(read) => {
                known.retain(|s| s.agent != AgentKind::Antigravity);
                known.extend_from_slice(read);
            }
            // The last numbers stay, marked as old.
            AgyReading::Failed => {
                if !known.iter().any(|s| s.agent == AgentKind::Antigravity) {
                    let label = AgentKind::Antigravity.label();
                    known.push(blank(AgentKind::Antigravity, label, "agy usage"));
                }
                for old in known.iter_mut() {
                    if old.agent == AgentKind::Antigravity {
                        old.error = Some("Antigravity did not answer.".into());
                    }
                }
            }
        }
        known.retain(|s| s.agent != AgentKind::Codex);
        known.extend_from_slice(&self.codex);
        if !known.iter().any(|s| s.agent == AgentKind::Claude) {
            known.extend_from_slice(&self.claude);
        }
        cache.probed_at_ms = now;
    }
}

#[cold]
#[inline(never)]
fn blank(agent: AgentKind, pool_label: &str, source: &str) -> ProviderQuotaSnapshot {
    ProviderQuotaSnapshot {
        agent,
        pool_label: pool_label.into(),
        account_key: None,
        plan_label: None,
        windows: Vec::new(),
        updated_at_ms: 0,
        source: source.into(),
        error: None,
    }
}

// Cache file

#[cold]
#[inline(never)]
fn state_path(home: &Path, file: &str) -> PathBuf {
    home.join(".multibot").join(file)
}

/// A missing, oversized or corrupt file reads as the default.
#[cold]
#[inline(never)]
fn read_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(file) = File::open(path) else {
        return T::default();
    };
    serde_json::from_reader(BufReader::new(file.take(CACHE_MAX_BYTES))).unwrap_or_default()
}

#[cold]
#[inline(never)]
fn load_cache(home: &Path) -> UsageLimitsCache {
    read_json(&state_path(home, CACHE_FILE))
}

/// Changes the cache file in one step, across threads and across daemons on this host.
#[cold]
#[inline(never)]
fn update_cache(
    home: &Path,
    change: impl FnOnce(&mut UsageLimitsCache),
) -> Result<UsageLimitsCache> {
    let _guard = CACHE_WRITE.lock().unwrap_or_else(PoisonError::into_inner);
    std::fs::create_dir_all(home.join(".multibot"))?;
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(state_path(home, CACHE_LOCK_FILE))?;
    lock.lock()?;
    let mut cache = load_cache(home);
    change(&mut cache);
    crate::peers::write_atomic(&state_path(home, CACHE_FILE), &serde_json::to_vec(&cache)?)?;
    Ok(cache)
}

// Accounts

/// The same on every host signed in to the account, and useless for signing in.
#[cold]
#[inline(never)]
fn account_key(agent: AgentKind, id: &str) -> Option<String> {
    let id = id.trim().to_ascii_lowercase();
    if id.is_empty() {
        return None;
    }
    let mut key = crate::providers::sha256_hex(format!("{}:{id}", agent.label()).as_bytes());
    key.truncate(16);
    Some(key)
}

/// Reads only the fields `T` names. Everything else, tokens included, is skipped while parsing.
#[cold]
#[inline(never)]
fn read_fields<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_reader(BufReader::new(File::open(path).ok()?)).ok()
}

/// The folder a harness environment variable names, when it is set.
#[cold]
#[inline(never)]
fn env_dir(home: &Path, name: &str) -> Option<PathBuf> {
    let raw = std::env::var(name).ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    Some(match raw.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(raw),
    })
}

/// The signed-in Claude account and its plan name.
#[cold]
#[inline(never)]
fn claude_account(home: &Path) -> (Option<String>, Option<String>) {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Config {
        oauth_account: Option<Account>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Account {
        account_uuid: Option<String>,
        email_address: Option<String>,
        plan_display_name: Option<String>,
    }
    let dir = env_dir(home, "CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.to_path_buf());
    let config = read_fields::<Config>(&dir.join(".claude.json"));
    let Some(account) = config.and_then(|config| config.oauth_account) else {
        return (None, None);
    };
    let id = account.account_uuid.or(account.email_address);
    let key = id.and_then(|id| account_key(AgentKind::Claude, &id));
    (key, account.plan_display_name)
}

#[cold]
#[inline(never)]
fn codex_account(home: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Auth {
        tokens: Option<Tokens>,
    }
    #[derive(Deserialize)]
    struct Tokens {
        account_id: Option<String>,
    }
    let dir = env_dir(home, "CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
    let id = read_fields::<Auth>(&dir.join("auth.json"))?
        .tokens?
        .account_id?;
    account_key(AgentKind::Codex, &id)
}

/// Antigravity lists every account it has seen and does not say which one is active, so only a
/// single entry names the account.
#[cold]
#[inline(never)]
fn agy_account(home: &Path) -> Option<String> {
    let path = home.join(".gemini/antigravity-cli/cache/default_cloud_project_ids.json");
    let accounts: BTreeMap<String, serde::de::IgnoredAny> = read_fields(&path)?;
    let mut emails = accounts.into_keys().filter(|key| key.contains('@'));
    let email = emails.next()?;
    if emails.next().is_some() {
        return None;
    }
    account_key(AgentKind::Antigravity, &email)
}

// Antigravity

#[cold]
#[inline(never)]
fn read_agy(home: &Path, path_var: Option<&OsStr>) -> AgyReading {
    let Some(bin) = crate::process::resolve_binary_with_path(home, path_var, "agy") else {
        return AgyReading::NotInstalled;
    };
    let pools = crate::cli_versions::run_and_parse(
        &bin,
        home,
        &["usage"],
        AGY_TIMEOUT,
        AGY_MAX_BYTES,
        parse_agy_usage,
    );
    let Some(pools) = pools else {
        return AgyReading::Failed;
    };
    let account_key = agy_account(home);
    let updated_at_ms = now_ms();
    AgyReading::Read(
        pools
            .into_iter()
            .map(|(pool, windows)| ProviderQuotaSnapshot {
                account_key: account_key.clone(),
                windows,
                updated_at_ms,
                ..blank(AgentKind::Antigravity, &pool, "agy usage")
            })
            .collect(),
    )
}

type AgyPools = Vec<(String, Vec<QuotaWindow>)>;

/// Parses `agy usage`. A pipe gets tab-separated rows with RFC 3339 reset times; a terminal gets
/// aligned columns with a local time, behind a spinner that redraws its line.
#[cold]
#[inline(never)]
fn parse_agy_usage(raw: &str) -> Option<AgyPools> {
    let text = strip_ansi(raw);
    let mut pools = AgyPools::new();
    for row in text.split(['\r', '\n']) {
        let Some((pool, window)) = parse_agy_row(row) else {
            continue;
        };
        let index = match pools.iter().position(|(known, _)| *known == pool) {
            Some(index) => index,
            None => {
                pools.push((pool, Vec::new()));
                pools.len() - 1
            }
        };
        let windows = &mut pools[index].1;
        windows.retain(|known| known.label != window.label);
        windows.push(window);
        windows.sort_by_key(|window| window.window_kind);
    }
    (!pools.is_empty()).then_some(pools)
}

#[cold]
#[inline(never)]
fn parse_agy_row(row: &str) -> Option<(String, QuotaWindow)> {
    let (name, rest) = row.split_once(" Limit Remaining")?;
    let (percent, reset) = rest.split_once('%')?;
    let remaining: f32 = percent.trim().parse().ok()?;
    if !remaining.is_finite() {
        return None;
    }
    let (pool, label, kind) = if let Some(pool) = name.strip_suffix("Five Hour") {
        (pool, "5-hour", QuotaWindowKind::FiveHour)
    } else if let Some(pool) = name.strip_suffix("Weekly") {
        (pool, "Weekly", QuotaWindowKind::Weekly)
    } else {
        let split = name.rfind('\t').or_else(|| name.rfind("  "))?;
        (&name[..split], name[split..].trim(), QuotaWindowKind::Other)
    };
    // A spinner glyph may still stand in front of the first row.
    let pool = pool
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim_end();
    if pool.is_empty() || label.is_empty() {
        return None;
    }
    let reset = reset.trim();
    let resets_at_ms = crate::providers::parse_iso_ms(reset).and_then(|ms| u64::try_from(ms).ok());
    let mut window = QuotaWindow::from_used(label, kind, 100.0 - remaining, resets_at_ms);
    if resets_at_ms.is_none() && !reset.is_empty() {
        window.resets_text = Some(reset.into());
    }
    Some((pool.into(), window))
}

/// Drops `ESC [ … letter` sequences, the only ones the CLI prints.
#[cold]
#[inline(never)]
fn strip_ansi(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            let _ = chars.by_ref().find(|c| ('@'..='~').contains(c));
        }
    }
    out
}

// Transcripts

/// The last 64 KB of a file, from its first whole line on.
#[cold]
#[inline(never)]
fn read_tail(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut raw = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut raw).ok()?;
    let text = String::from_utf8_lossy(&raw);
    if start == 0 {
        return Some(text.into_owned());
    }
    text.split_once('\n').map(|(_, rest)| rest.to_string())
}

type Transcripts = Vec<(SystemTime, PathBuf)>;

#[cold]
#[inline(never)]
fn push_transcript(files: &mut Transcripts, entry: &std::fs::DirEntry) {
    let path = entry.path();
    if path
        .extension()
        .is_some_and(|extension| extension == "jsonl")
        && let Ok(modified) = entry.metadata().and_then(|meta| meta.modified())
    {
        files.push((modified, path));
    }
}

#[cold]
#[inline(never)]
fn keep_newest(files: &mut Transcripts) {
    files.sort_by(|a, b| b.cmp(a));
    files.truncate(MAX_TRANSCRIPTS);
}

/// Rollouts lie in `year/month/day` folders, so the last names come first and old days are never
/// opened.
#[cold]
#[inline(never)]
fn find_rollouts(dir: &Path, depth: usize, files: &mut Transcripts) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            folders.push(entry.path());
        } else {
            push_transcript(files, &entry);
        }
    }
    folders.sort();
    for folder in folders.into_iter().rev() {
        if depth == 0 || files.len() >= ROLLOUT_CANDIDATES {
            return;
        }
        find_rollouts(&folder, depth - 1, files);
    }
}

#[cold]
#[inline(never)]
fn read_codex(home: &Path) -> Vec<ProviderQuotaSnapshot> {
    let mut files = Transcripts::new();
    for root in crate::providers::codex::codex_discovery_roots(home) {
        let mut found = Transcripts::new();
        find_rollouts(&root, 3, &mut found);
        files.append(&mut found);
    }
    keep_newest(&mut files);
    let mut pools = BTreeMap::new();
    for (_, path) in files {
        if let Some(tail) = read_tail(&path) {
            parse_codex_rate_limits(&tail, &mut pools);
        }
    }
    let account_key = codex_account(home);
    pools
        .into_values()
        .map(|pool| ProviderQuotaSnapshot {
            account_key: account_key.clone(),
            ..pool
        })
        .collect()
}

/// Keeps the newest reading of every pool the rollout names.
#[cold]
#[inline(never)]
fn parse_codex_rate_limits(tail: &str, pools: &mut BTreeMap<String, ProviderQuotaSnapshot>) {
    for line in tail.lines().filter(|line| line.contains("\"rate_limits\"")) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = &value["payload"];
        if payload["type"] != "token_count" {
            continue;
        }
        let Some(updated_at_ms) = event_time(&value) else {
            continue;
        };
        let limits = &payload["rate_limits"];
        let windows: Vec<_> = [&limits["primary"], &limits["secondary"]]
            .into_iter()
            .filter_map(codex_window)
            .collect();
        let pool = limits["limit_name"]
            .as_str()
            .or_else(|| limits["limit_id"].as_str().filter(|id| *id != "codex"))
            .unwrap_or("Codex");
        let newer = pools
            .get(pool)
            .is_none_or(|known| known.updated_at_ms <= updated_at_ms);
        if windows.is_empty() || !newer {
            continue;
        }
        pools.insert(
            pool.to_string(),
            ProviderQuotaSnapshot {
                plan_label: limits["plan_type"].as_str().map(Into::into),
                windows,
                updated_at_ms,
                ..blank(AgentKind::Codex, pool, "codex rollout")
            },
        );
    }
}

#[cold]
#[inline(never)]
fn codex_window(value: &Value) -> Option<QuotaWindow> {
    let used = value["used_percent"].as_f64()? as f32;
    let minutes = value["window_minutes"].as_u64()?;
    let (label, kind) = match minutes {
        0..=360 => ("5-hour".to_string(), QuotaWindowKind::FiveHour),
        7200.. => ("Weekly".to_string(), QuotaWindowKind::Weekly),
        _ => (format!("{}-hour", minutes / 60), QuotaWindowKind::Other),
    };
    let resets_at_ms = unix_secs_to_ms(&value["resets_at"]);
    Some(QuotaWindow::from_used(label, kind, used, resets_at_ms))
}

#[cold]
#[inline(never)]
fn unix_secs_to_ms(value: &Value) -> Option<u64> {
    value.as_u64().map(|secs| secs.saturating_mul(1000))
}

#[cold]
#[inline(never)]
fn event_time(value: &Value) -> Option<u64> {
    let stamp = value.get("timestamp").or_else(|| value.get("written_at"))?;
    crate::providers::parse_iso_ms(stamp.as_str()?).and_then(|ms| u64::try_from(ms).ok())
}

// Claude

/// Saves the limits Claude just reported for the account it is signed in to.
#[cold]
#[inline(never)]
pub(crate) fn record_claude_event(home: &Path, event: &Value) {
    let windows = parse_claude_windows(event);
    let now = now_ms();
    let repeated = |known: &ProviderQuotaSnapshot| {
        known.agent == AgentKind::Claude
            && now.saturating_sub(known.updated_at_ms) < CLAUDE_REPEAT_MS
            && windows.iter().all(|window| known.windows.contains(window))
    };
    if windows.is_empty() || load_cache(home).snapshots.iter().any(repeated) {
        return;
    }
    let (account_key, plan_label) = claude_account(home);
    let reading = ProviderQuotaSnapshot {
        account_key,
        plan_label,
        windows,
        updated_at_ms: now,
        ..blank(AgentKind::Claude, "Claude", "claude rate_limit_event")
    };
    if let Err(error) = update_cache(home, |cache| merge_claude(&mut cache.snapshots, reading)) {
        eprintln!("Cannot save the Claude usage limits: {error:#}");
    }
}

/// One event often names a single window, so the others keep their last value and its age.
#[cold]
#[inline(never)]
fn merge_claude(snapshots: &mut Vec<ProviderQuotaSnapshot>, mut reading: ProviderQuotaSnapshot) {
    let now = reading.updated_at_ms;
    let same = snapshots.iter().position(|known| {
        known.agent == AgentKind::Claude && known.account_key == reading.account_key
    });
    if let Some(index) = same {
        let known = snapshots.remove(index);
        for mut window in known.windows {
            if !reading.windows.iter().any(|new| new.label == window.label) {
                window.read_at_ms.get_or_insert(known.updated_at_ms);
                reading.windows.push(window);
            }
        }
        reading.windows.sort_by_key(|window| window.window_kind);
    }
    snapshots.push(reading);
    snapshots.retain(|known| {
        known.agent != AgentKind::Claude || known.updated_at_ms + CLAUDE_KEEP_MS > now
    });
}

/// `unifiedWindows` holds the windows the reply counted toward. Older versions name one window next
/// to it, and only once it runs low. A window without a utilization says nothing, so it is left out.
#[cold]
#[inline(never)]
fn parse_claude_windows(event: &Value) -> Vec<QuotaWindow> {
    let info = &event["rate_limit_info"];
    let mut windows: Vec<QuotaWindow> = info["unifiedWindows"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, window)| claude_window(name, window))
        .collect();
    if let Some(window) = info["rateLimitType"]
        .as_str()
        .and_then(|name| claude_window(name, info))
        && !windows.iter().any(|known| known.label == window.label)
    {
        windows.push(window);
    }
    windows.sort_by_key(|window| window.window_kind);
    windows
}

#[cold]
#[inline(never)]
fn claude_window(name: &str, window: &Value) -> Option<QuotaWindow> {
    let used = (window["utilization"].as_f64()? * 100.0) as f32;
    let (label, kind) = match name {
        "five_hour" => ("5-hour".to_string(), QuotaWindowKind::FiveHour),
        "seven_day" => ("Weekly".to_string(), QuotaWindowKind::Weekly),
        _ => match name.strip_prefix("seven_day_") {
            Some(model) => (format!("Weekly {model}"), QuotaWindowKind::Other),
            None => (name.replace('_', " "), QuotaWindowKind::Other),
        },
    };
    let resets_at_ms = unix_secs_to_ms(&window["resetsAt"]);
    Some(QuotaWindow::from_used(label, kind, used, resets_at_ms))
}

/// A first reading for a host where Claude ran before this daemon listened.
#[cold]
#[inline(never)]
fn read_claude_transcripts(home: &Path) -> Vec<ProviderQuotaSnapshot> {
    let mut files = Transcripts::new();
    for root in crate::providers::claude::claude_discovery_roots(home) {
        for project in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let sessions = std::fs::read_dir(project.path());
            for entry in sessions.into_iter().flatten().flatten() {
                push_transcript(&mut files, &entry);
            }
            keep_newest(&mut files);
        }
    }
    let mut events: Vec<(u64, Vec<QuotaWindow>)> = Vec::new();
    for (_, path) in files {
        let tail = read_tail(&path).unwrap_or_default();
        for line in tail.lines() {
            if line.contains("\"rate_limit_event\"")
                && let Ok(value) = serde_json::from_str::<Value>(line)
                && value["type"] == "rate_limit_event"
                && let Some(at) = event_time(&value)
            {
                events.push((at, parse_claude_windows(&value)));
            }
        }
    }
    events.sort_by_key(|(at, _)| *at);
    let mut found = Vec::new();
    for (updated_at_ms, windows) in events {
        if !windows.is_empty() {
            let reading = ProviderQuotaSnapshot {
                windows,
                updated_at_ms,
                ..blank(AgentKind::Claude, "Claude", "claude transcript")
            };
            merge_claude(&mut found, reading);
        }
    }
    if let Some(reading) = found.first_mut() {
        (reading.account_key, reading.plan_label) = claude_account(home);
    }
    found
}

#[cfg(test)]
#[path = "usage_limits_tests.rs"]
mod tests;
