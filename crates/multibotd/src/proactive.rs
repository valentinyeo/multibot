//! Proactive mode: chats the daemon wakes on a schedule so they check for work on their own.
//!
//! Each chat has at most one small JSON file at `~/.multibot/proactive/<session_id>.json`. That
//! file is the truth: every change goes through its lock, so two daemons on one host never run
//! the same check-in twice and a mode turned off stays off.
use crate::board_pulse::valid_id;
use crate::process::ProcessManager;
use crate::providers::{ArchiveStore, MetadataStore, now_ms, with_file_lock, write_json_atomic};
use crate::sessions::Sessions;
use anyhow::{Context, Result, bail};
use multibot_proto::{
    AgentKind, PermissionLevel, ProactiveConfig, ServerEvent, SessionOptions, SessionSummary,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

/// Opens every proactive prompt, so transcripts classify the turn as background work.
pub(crate) const PROMPT_TAG: &str = "[Multibot proactive]";

const DIR: &str = ".multibot/proactive";

fn config_path(home: &Path, session_id: &str) -> Option<PathBuf> {
    valid_id(session_id).then(|| home.join(DIR).join(format!("{session_id}.json")))
}

fn require_path(home: &Path, session_id: &str) -> Result<PathBuf> {
    config_path(home, session_id).context("invalid session id")
}

/// Session ids that have a config file. One directory read, and empty when there is none.
fn stored_ids(home: &Path) -> HashSet<String> {
    let Ok(entries) = std::fs::read_dir(home.join(DIR)) else {
        return HashSet::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_suffix(".json").map(str::to_string)
        })
        .collect()
}

pub(crate) fn load(home: &Path, session_id: &str) -> Option<ProactiveConfig> {
    let raw = std::fs::read(config_path(home, session_id)?).ok()?;
    serde_json::from_slice::<ProactiveConfig>(&raw)
        .ok()
        .map(ProactiveConfig::sanitized)
}

fn load_all(home: &Path) -> HashMap<String, ProactiveConfig> {
    stored_ids(home)
        .into_iter()
        .filter_map(|id| load(home, &id).map(|config| (id, config)))
        .collect()
}

fn save(home: &Path, session_id: &str, config: &ProactiveConfig) -> Result<()> {
    let path = require_path(home, session_id)?;
    with_file_lock(&path, || write_json_atomic(&path, config))
}

fn remove(home: &Path, session_id: &str) -> Result<()> {
    let path = require_path(home, session_id)?;
    if !path.exists() {
        return Ok(());
    }
    with_file_lock(&path, || match std::fs::remove_file(&path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    })
}

/// Reads, edits and rewrites one config under its lock. `edit` returns whether it changed
/// anything; the result is the config now on disk with that answer, or `None` without a config.
fn edit(
    home: &Path,
    session_id: &str,
    edit: impl FnOnce(&mut ProactiveConfig) -> bool,
) -> Result<Option<(ProactiveConfig, bool)>> {
    let path = require_path(home, session_id)?;
    with_file_lock(&path, || {
        let Some(mut config) = load(home, session_id) else {
            return Ok(None);
        };
        let changed = edit(&mut config);
        if changed {
            write_json_atomic(&path, &config)?;
        }
        Ok(Some((config, changed)))
    })
}

/// Moves a schedule to the chat id that replaces `old_id`, keeping its due time. Returns the
/// moved config, or `None` when there was none.
pub(crate) fn transfer_session(
    home: &Path,
    old_id: &str,
    new_id: &str,
) -> Result<Option<ProactiveConfig>> {
    let old_path = require_path(home, old_id)?;
    require_path(home, new_id)?;
    if old_id == new_id || !old_path.exists() {
        return Ok(None);
    }
    with_file_lock(&old_path, || {
        let Some(config) = load(home, old_id) else {
            return Ok(None);
        };
        save(home, new_id, &config)?;
        // Not `remove`, which would wait for the lock held here.
        if let Err(err) = std::fs::remove_file(&old_path) {
            eprintln!("failed to remove moved proactive schedule for {old_id}: {err}");
        }
        Ok(Some(config))
    })
}

/// Fills `proactive` on every session that has a stored config.
pub(crate) fn populate(home: &Path, sessions: &mut [SessionSummary]) {
    let ids = stored_ids(home);
    for session in sessions.iter_mut() {
        session.proactive = if ids.contains(&session.id) {
            load(home, &session.id)
        } else {
            None
        };
    }
}

fn interval_ms(config: &ProactiveConfig) -> i64 {
    i64::from(config.interval_mins) * 60_000
}

fn build_proactive_prompt(config: &ProactiveConfig, kickoff: bool) -> String {
    let cadence = match config.cadence_label() {
        label if label == "Daily" => "once a day".to_string(),
        label => format!("every {label}"),
    };
    let opening = if kickoff {
        format!(
            "Proactive mode is on for this chat. This is the first check-in; the next ones run {cadence}."
        )
    } else {
        format!("Scheduled check-in for this chat, running {cadence}.")
    };
    let goal = if config.goal.is_empty() {
        String::new()
    } else {
        format!("\nWatch goal from the user: {}\n", config.goal)
    };
    format!(
        "{PROMPT_TAG} {opening}\n\
         {goal}\n\
         Act as a proactive teammate for this chat's workspace and context. Check the relevant \
         tools, files, boards, pull requests and tasks for new work, changes or blockers.\n\
         \n\
         Quietly do safe read-only checks and reversible preparation such as drafts. Never spend \
         money, delete live data, send external messages or make irreversible changes without \
         explicit approval.\n\
         \n\
         Start your reply with exactly one of these markers:\n\
         - [silent] when nothing needs the user's attention, followed by a one-line status note.\n\
         - [notify] when you found something actionable, completed meaningful work, hit a blocker, \
         or need an answer, decision or approval, followed by a short plain-English summary and \
         the next step.\n\
         \n\
         If something you raised earlier still needs the user and has no answer yet, use [notify] \
         and repeat it, because a [silent] reply hides it."
    )
}

/// Keeps a chat set to Ask or Auto on that level while nobody is watching. Without this a
/// Claude turn that names no permission runs with full access. Other harnesses report no level,
/// and naming one would replace their live host.
fn unattended_options(session: &SessionSummary) -> Option<SessionOptions> {
    session
        .effective_permission
        .filter(|level| *level != PermissionLevel::FullAccess)
        .map(|level| SessionOptions {
            permission: Some(level),
            ..Default::default()
        })
}

struct Scheduler {
    home: PathBuf,
    process_mgr: Arc<ProcessManager>,
    sessions: Sessions,
    configs: Mutex<HashMap<String, ProactiveConfig>>,
    wake: Notify,
}

pub(crate) struct ProactiveManager {
    scheduler: Arc<Scheduler>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[cold]
#[inline(never)]
fn load_and_repair(home: &Path) -> HashMap<String, ProactiveConfig> {
    let now = now_ms();
    let mut configs = load_all(home);
    for (id, config) in configs.iter_mut().filter(|(_, config)| config.enabled) {
        // Covers a missing time and one a wrong clock pushed too far out. Written back,
        // because `claim` trusts the file.
        let repaired = edit(home, id, |stored| {
            let latest = now.saturating_add(interval_ms(stored));
            let wrong = stored.next_run_ms.is_none_or(|due| due > latest);
            if wrong {
                stored.next_run_ms = Some(latest);
            }
            wrong
        });
        match repaired {
            Ok(Some((stored, _))) => *config = stored,
            Ok(None) => config.enabled = false,
            Err(err) => eprintln!("failed to check proactive schedule for {id}: {err:#}"),
        }
    }
    configs
}

impl ProactiveManager {
    /// Loads saved schedules and starts the scheduler task lazily once any schedule is enabled.
    pub(crate) fn new(home: PathBuf, process_mgr: Arc<ProcessManager>, sessions: Sessions) -> Self {
        let configs = if home.join(DIR).is_dir() {
            load_and_repair(&home)
        } else {
            HashMap::new()
        };
        let has_enabled = configs.values().any(|config| config.enabled);
        let scheduler = Arc::new(Scheduler {
            home,
            process_mgr,
            sessions,
            configs: Mutex::new(configs),
            wake: Notify::new(),
        });
        let manager = Self {
            scheduler,
            task: Mutex::new(None),
        };
        if has_enabled {
            manager.ensure_task_started();
        }
        manager
    }

    #[cold]
    #[inline(never)]
    fn ensure_task_started(&self) {
        let mut slot = self.task.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(tokio::spawn(Arc::clone(&self.scheduler).run()));
        }
    }

    pub(crate) fn has_enabled_sessions(&self) -> bool {
        self.scheduler
            .configs()
            .values()
            .any(|config| config.enabled)
    }

    pub(crate) fn set_session_proactive(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
        agent: AgentKind,
        source_path: Option<String>,
        proactive: Option<ProactiveConfig>,
        run_now: bool,
    ) {
        let fail = |code: &str, message: String| {
            let _ = reply.send(ServerEvent::Error {
                code: code.into(),
                message,
            });
        };
        if agent == AgentKind::Shell {
            fail(
                "proactive_unsupported",
                "Shell sessions cannot use proactive mode.".into(),
            );
            return;
        }
        let enabled = proactive.as_ref().is_some_and(|config| config.enabled);
        let kickoff = run_now && enabled;
        if let Err(err) = self.scheduler.store(&session_id, proactive) {
            fail(
                "proactive_failed",
                format!("Failed to save proactive mode: {err:#}"),
            );
            return;
        }
        if enabled {
            self.ensure_task_started();
        }
        self.scheduler.wake.notify_one();

        let manager = &self.scheduler.process_mgr;
        match source_path.map(PathBuf::from).filter(|path| path.is_file()) {
            Some(path) => {
                let mut session = manager.summarize_now(agent, &path);
                session.id = session_id.clone();
                manager.send_session_updated(reply, session);
            }
            None => manager.publish_session_summary(&session_id),
        }

        if kickoff {
            // Finding the chat scans the disk, and the caller serves every connected client.
            let scheduler = Arc::clone(&self.scheduler);
            let reply = reply.clone();
            tokio::spawn(async move {
                if let Err(err) = scheduler.kickoff(&session_id).await {
                    let _ = reply.send(ServerEvent::Error {
                        code: "proactive_failed".into(),
                        message: format!("Could not start the check-in: {err:#}"),
                    });
                }
            });
        }
    }

    /// Starts running a schedule that `transfer_session` moved to this chat id on disk.
    pub(crate) fn adopt_session(&self, session_id: &str) {
        let Some(config) = load(&self.scheduler.home, session_id) else {
            return;
        };
        let enabled = config.enabled;
        self.scheduler
            .configs()
            .insert(session_id.to_string(), config);
        if enabled {
            self.ensure_task_started();
        }
        self.scheduler.wake.notify_one();
    }

    /// Ends proactive mode for a chat that was archived.
    pub(crate) fn disable_session(&self, session_id: &str) {
        self.scheduler.disable(session_id);
        self.scheduler.wake.notify_one();
    }

    pub(crate) async fn shutdown(&mut self) {
        let task = self.task.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Scheduler {
    fn configs(&self) -> MutexGuard<'_, HashMap<String, ProactiveConfig>> {
        self.configs.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cold]
    #[inline(never)]
    async fn run(self: Arc<Self>) {
        loop {
            let next_due = self
                .configs()
                .values()
                .filter(|config| config.enabled)
                .filter_map(|config| config.next_run_ms)
                .min();
            let Some(due) = next_due else {
                self.wake.notified().await;
                continue;
            };
            let wait = u64::try_from(due.saturating_sub(now_ms())).unwrap_or(0);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(wait)) => {
                    // Claiming would book the next check-in and skip this one. Left due on disk,
                    // it runs as soon as the hub that takes over starts.
                    if self.process_mgr.is_retiring() {
                        return;
                    }
                    self.run_due_checks(now_ms()).await;
                }
                _ = self.wake.notified() => {}
            }
        }
    }

    /// Saves a new schedule, or removes it for `None`, on disk and then in memory.
    fn store(&self, session_id: &str, proactive: Option<ProactiveConfig>) -> Result<()> {
        let mut configs = self.configs();
        let Some(config) = proactive else {
            remove(&self.home, session_id)?;
            configs.remove(session_id);
            return Ok(());
        };
        let mut config = config.sanitized();
        config.last_run_ms = config
            .last_run_ms
            .or_else(|| configs.get(session_id).and_then(|old| old.last_run_ms));
        config.next_run_ms = config
            .enabled
            .then(|| now_ms().saturating_add(interval_ms(&config)));
        save(&self.home, session_id, &config)?;
        configs.insert(session_id.to_string(), config);
        Ok(())
    }

    fn disable(&self, session_id: &str) {
        let mut configs = self.configs();
        if let Err(err) = remove(&self.home, session_id) {
            eprintln!("failed to remove proactive schedule for {session_id}: {err:#}");
        }
        configs.remove(session_id);
    }

    /// Books the due check-in by moving the next one forward, before anything can fail or wait.
    /// False when another daemon already took it, or the user changed or removed the schedule.
    fn claim(&self, session_id: &str, now: i64) -> bool {
        let mut configs = self.configs();
        let result = edit(&self.home, session_id, |config| {
            let due = config.enabled && config.next_run_ms.is_none_or(|at| at <= now);
            if due {
                config.next_run_ms = Some(now.saturating_add(interval_ms(config)));
            }
            due
        });
        match result {
            Ok(Some((config, claimed))) => {
                configs.insert(session_id.to_string(), config);
                claimed
            }
            Ok(None) => {
                configs.remove(session_id);
                false
            }
            Err(err) => {
                eprintln!("failed to advance proactive schedule for {session_id}: {err:#}");
                // Still move on in memory, so a full disk cannot turn this into a tight loop.
                if let Some(config) = configs.get_mut(session_id) {
                    config.next_run_ms = Some(now.saturating_add(interval_ms(config)));
                }
                false
            }
        }
    }

    fn record_run(&self, session_id: &str, now: i64) {
        let mut configs = self.configs();
        let result = edit(&self.home, session_id, |config| {
            config.last_run_ms = Some(now);
            true
        });
        match result {
            Ok(Some((config, _))) => {
                configs.insert(session_id.to_string(), config);
            }
            Ok(None) => {
                configs.remove(session_id);
            }
            Err(err) => {
                eprintln!("failed to record proactive check-in for {session_id}: {err:#}");
            }
        }
    }

    async fn run_due_checks(&self, now: i64) {
        let due: Vec<String> = self
            .configs()
            .iter()
            .filter(|(_, config)| config.enabled && config.next_run_ms.is_some_and(|at| at <= now))
            .map(|(id, _)| id.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        let archive = ArchiveStore::load(&self.home);
        let mut ready = Vec::new();
        for id in due {
            if archive.is_archived(&id) {
                self.disable(&id);
            } else if self.claim(&id, now) && self.process_mgr.is_free_for_background_turn(&id) {
                ready.push(id);
            }
        }
        if ready.is_empty() {
            return;
        }
        let listed = match self.sessions.list().await {
            Ok(listed) => listed,
            Err(err) => {
                eprintln!("proactive check-ins skipped, cannot list sessions: {err:#}");
                return;
            }
        };
        for id in ready {
            if let Err(err) = self.check_in(&id, &listed, false).await {
                eprintln!("proactive check-in for {id} failed: {err:#}");
            }
        }
    }

    async fn kickoff(&self, session_id: &str) -> Result<()> {
        let listed = self.sessions.list().await?;
        self.check_in(session_id, &listed, true).await
    }

    /// Sends one check-in, or quietly does nothing when the chat is busy or the mode went off.
    async fn check_in(
        &self,
        session_id: &str,
        listed: &[SessionSummary],
        kickoff: bool,
    ) -> Result<()> {
        let Some(session) = self.find_session(session_id, listed) else {
            bail!("chat not found on this host");
        };
        if session.agent == AgentKind::Shell || session.working {
            return Ok(());
        }
        // Prompting a chat another daemon hosts would start a second agent on one transcript.
        if self.sessions.is_owned_elsewhere(session_id).await? {
            return Ok(());
        }
        let config = self.configs().get(session_id).cloned();
        let Some(config) = config.filter(|config| config.enabled) else {
            return Ok(());
        };
        // Last check before the send, with no await in between.
        if !self.process_mgr.is_free_for_background_turn(session_id) {
            return Ok(());
        }
        // Not `send_prompt`: that counts as a person and would clear the login/quota pause.
        self.process_mgr
            .send_background_prompt(
                session_id,
                session.agent,
                session.cwd.as_deref(),
                &build_proactive_prompt(&config, kickoff),
                unattended_options(&session),
                None,
            )
            .await?;
        self.record_run(session_id, now_ms());
        Ok(())
    }

    fn find_session(&self, session_id: &str, listed: &[SessionSummary]) -> Option<SessionSummary> {
        if let Some(session) = listed.iter().find(|session| session.id == session_id) {
            return Some(session.clone());
        }
        let metadata = MetadataStore::load(&self.home);
        let entry = metadata.get(session_id)?;
        Some(SessionSummary {
            id: session_id.to_string(),
            agent: entry.agent?,
            cwd: entry.cwd.clone(),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ArchivedEntry;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_home(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "multibotd-proactive-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config(goal: &str) -> ProactiveConfig {
        ProactiveConfig {
            enabled: true,
            interval_mins: 60,
            goal: goal.into(),
            last_run_ms: None,
            next_run_ms: None,
        }
    }

    /// A manager whose disk lane is closed, so listing chats fails and no agent ever starts.
    fn manager(home: &Path) -> ProactiveManager {
        let (out, _) = mpsc::unbounded_channel();
        let (disk, _) = std::sync::mpsc::channel();
        let process = ProcessManager::new(home.to_path_buf(), out);
        let sessions = Sessions::new(home.to_path_buf(), Arc::clone(&process), disk);
        ProactiveManager::new(home.to_path_buf(), process, sessions)
    }

    fn set(manager: &ProactiveManager, agent: AgentKind, proactive: Option<ProactiveConfig>) {
        let (reply, _) = mpsc::unbounded_channel();
        manager.set_session_proactive(&reply, "s1".into(), agent, None, proactive, false);
    }

    #[test]
    fn store_round_trips_and_refuses_ids_that_leave_its_directory() {
        let home = temp_home("store");
        assert_eq!(load(&home, "s1"), None);
        save(&home, "s1", &config("Watch CI")).unwrap();
        assert_eq!(load(&home, "s1"), Some(config("Watch CI")));
        assert_eq!(load_all(&home).len(), 1);
        for id in ["", "../escape", "a/b", "a\\b", "a\nb"] {
            assert!(save(&home, id, &config("")).is_err(), "{id:?}");
            assert_eq!(load(&home, id), None, "{id:?}");
        }
        remove(&home, "s1").unwrap();
        remove(&home, "s1").unwrap();
        assert!(load_all(&home).is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn schedule_files_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("mode");
        save(&home, "s1", &config("")).unwrap();
        let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(home.join(DIR)), 0o700);
        assert_eq!(mode(config_path(&home, "s1").unwrap()), 0o600);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn populate_follows_the_files_and_clears_stale_values() {
        let home = temp_home("populate");
        let mut sessions = vec![
            SessionSummary {
                id: "s1".into(),
                ..Default::default()
            },
            SessionSummary {
                id: "s2".into(),
                proactive: Some(config("stale")),
                ..Default::default()
            },
        ];
        save(&home, "s1", &config("Watch CI")).unwrap();
        populate(&home, &mut sessions);
        assert_eq!(sessions[0].proactive, Some(config("Watch CI")));
        assert_eq!(sessions[1].proactive, None);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn prompt_carries_tag_cadence_goal_and_both_markers() {
        let prompt = build_proactive_prompt(&config("Watch failing CI"), false);
        assert!(prompt.starts_with("[Multibot proactive] Scheduled check-in"));
        for part in ["every 1h", "Watch failing CI", "[silent]", "[notify]"] {
            assert!(prompt.contains(part), "{part}: {prompt}");
        }
        let daily = ProactiveConfig {
            interval_mins: 1440,
            ..config("")
        };
        let kickoff = build_proactive_prompt(&daily, true);
        assert!(kickoff.contains("first check-in"));
        assert!(kickoff.contains("once a day"));
        assert!(!kickoff.contains("Watch goal"));
    }

    #[test]
    fn unattended_turns_keep_a_restricted_permission_level() {
        let options = |level| {
            unattended_options(&SessionSummary {
                effective_permission: level,
                ..Default::default()
            })
            .and_then(|options| options.permission)
        };
        assert_eq!(
            options(Some(PermissionLevel::Ask)),
            Some(PermissionLevel::Ask)
        );
        assert_eq!(
            options(Some(PermissionLevel::Auto)),
            Some(PermissionLevel::Auto)
        );
        assert_eq!(options(Some(PermissionLevel::FullAccess)), None);
        assert_eq!(options(None), None);
    }

    #[tokio::test]
    async fn enable_disable_and_archive_flip_the_enabled_state() {
        let home = temp_home("enabled");
        let mut manager = manager(&home);
        assert!(!manager.has_enabled_sessions());

        set(&manager, AgentKind::Shell, Some(config("")));
        assert!(!manager.has_enabled_sessions());

        set(&manager, AgentKind::Claude, Some(config("  Watch CI ")));
        assert!(manager.has_enabled_sessions());
        let stored = load(&home, "s1").unwrap();
        assert_eq!(stored.goal, "Watch CI");
        assert!(stored.next_run_ms.is_some_and(|at| at > now_ms()));

        set(&manager, AgentKind::Claude, None);
        assert!(!manager.has_enabled_sessions());
        assert_eq!(load(&home, "s1"), None);

        set(&manager, AgentKind::Claude, Some(config("")));
        manager.disable_session("s1");
        assert!(!manager.has_enabled_sessions());
        assert_eq!(load(&home, "s1"), None);
        manager.shutdown().await;
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn a_moved_schedule_keeps_its_due_time_and_runs_under_the_new_id() {
        let home = temp_home("transfer");
        let mut manager = manager(&home);
        set(&manager, AgentKind::Claude, Some(config("Watch CI")));
        manager.scheduler.record_run("s1", 42);
        let before = load(&home, "s1").unwrap();

        assert_eq!(transfer_session(&home, "s1", "s1").unwrap(), None);
        assert!(transfer_session(&home, "s1", "../escape").is_err());
        assert_eq!(load(&home, "s1"), Some(before.clone()));

        let moved = transfer_session(&home, "s1", "s2").unwrap();
        assert_eq!(moved, Some(before.clone()));
        manager.disable_session("s1");
        assert!(!manager.has_enabled_sessions());
        manager.adopt_session("s2");
        assert!(manager.has_enabled_sessions());
        assert_eq!(load(&home, "s1"), None);
        assert_eq!(load(&home, "s2"), Some(before.clone()));
        {
            let configs = manager.scheduler.configs();
            assert_eq!(configs.len(), 1);
            assert_eq!(configs["s2"], before);
        }
        assert!(
            manager
                .scheduler
                .claim("s2", before.next_run_ms.unwrap())
        );

        assert_eq!(transfer_session(&home, "s1", "s3").unwrap(), None);
        manager.adopt_session("s3");
        assert_eq!(manager.scheduler.configs().len(), 1);
        manager.shutdown().await;
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn shell_chats_are_refused_with_a_clear_error() {
        let home = temp_home("shell");
        let mut manager = manager(&home);
        let (reply, mut events) = mpsc::unbounded_channel();
        manager.set_session_proactive(
            &reply,
            "s1".into(),
            AgentKind::Shell,
            None,
            Some(config("")),
            true,
        );
        assert!(matches!(
            events.try_recv(),
            Ok(ServerEvent::Error { code, .. }) if code == "proactive_unsupported"
        ));
        manager.shutdown().await;
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn updating_keeps_the_last_run_and_a_restart_restores_the_schedule() {
        let home = temp_home("restart");
        let mut first = manager(&home);
        set(&first, AgentKind::Claude, Some(config("")));
        first.scheduler.record_run("s1", 42);
        set(&first, AgentKind::Claude, Some(config("New goal")));
        first.shutdown().await;

        let mut second = manager(&home);
        assert!(second.has_enabled_sessions());
        let restored = second.scheduler.configs()["s1"].clone();
        assert_eq!(restored.last_run_ms, Some(42));
        assert_eq!(restored.goal, "New goal");
        second.shutdown().await;
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn a_restart_repairs_a_missing_or_far_future_time_on_disk() {
        let home = temp_home("repair");
        for wrong in [None, Some(i64::MAX)] {
            let broken = ProactiveConfig {
                next_run_ms: wrong,
                ..config("")
            };
            save(&home, "s1", &broken).unwrap();
            let mut manager = manager(&home);
            let latest = now_ms() + 60 * 60_000;
            let due = load(&home, "s1").unwrap().next_run_ms.unwrap();
            assert!(due <= latest, "{wrong:?}: {due}");
            assert!(manager.scheduler.claim("s1", latest), "{wrong:?}");
            manager.shutdown().await;
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn due_checks_advance_once_and_drop_archived_chats() {
        let home = temp_home("due");
        let mut manager = manager(&home);
        set(&manager, AgentKind::Claude, Some(config("")));
        let now = now_ms() + 2 * 60 * 60_000;
        manager.scheduler.run_due_checks(now).await;
        // The check-in itself failed, because this manager cannot list chats. It still moved on.
        let next = Some(now + 60 * 60_000);
        assert_eq!(manager.scheduler.configs()["s1"].next_run_ms, next);
        assert_eq!(load(&home, "s1").unwrap().next_run_ms, next);
        assert_eq!(load(&home, "s1").unwrap().last_run_ms, None);

        ArchiveStore::update(&home, |archive| {
            archive.archived.insert(
                "s1".into(),
                ArchivedEntry {
                    kill_process: false,
                    archived_at_ms: 1,
                    agent: Some(AgentKind::Claude),
                    source_path: None,
                },
            );
        })
        .unwrap();
        manager.scheduler.run_due_checks(now + 60 * 60_000).await;
        assert!(!manager.has_enabled_sessions());
        assert_eq!(load(&home, "s1"), None);
        manager.shutdown().await;
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn a_retiring_hub_leaves_due_check_ins_for_the_next_one() {
        let home = temp_home("retiring");
        let due = ProactiveConfig {
            next_run_ms: Some(1),
            ..config("")
        };
        save(&home, "s1", &due).unwrap();
        let mut manager = manager(&home);
        // The scheduler task first runs at the next await, so the hub retires before it.
        manager.scheduler.process_mgr.begin_retiring();
        let task = manager.task.lock().unwrap().take().unwrap();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the scheduler must stop instead of spinning on a due check-in")
            .unwrap();
        assert_eq!(load(&home, "s1").unwrap().next_run_ms, Some(1));
        manager.shutdown().await;
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn a_check_in_another_daemon_took_is_not_claimed_again() {
        let home = temp_home("claim");
        let mut first = manager(&home);
        set(&first, AgentKind::Claude, Some(config("")));
        let mut second = manager(&home);
        let now = now_ms() + 2 * 60 * 60_000;
        assert!(first.scheduler.claim("s1", now));
        assert!(!second.scheduler.claim("s1", now));

        set(&first, AgentKind::Claude, None);
        assert!(!second.scheduler.claim("s1", now * 2));
        assert!(!second.has_enabled_sessions());
        first.shutdown().await;
        second.shutdown().await;
        std::fs::remove_dir_all(home).unwrap();
    }

    /// Runs a real scheduled turn against a stand-in `claude` that records what it was given.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_due_check_in_reaches_the_agent_with_its_permission_level() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("dispatch");
        let sid = "3b0f6c1e-5a0e-4c53-9d51-0f6f7d1f2a10";
        let transcript = home.join(format!(".claude/projects/repo/{sid}.jsonl"));
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        std::fs::write(
            &transcript,
            concat!(
                r#"{"type":"system","subtype":"init","permissionMode":"default"}"#,
                "\n",
                r#"{"type":"user","uuid":"u1","message":{"content":"Hello"}}"#,
                "\n",
                r#"{"type":"assistant","uuid":"a1","message":{"stop_reason":"end_turn","content":[{"type":"text","text":"Hi"}]}}"#,
                "\n"
            ),
        )
        .unwrap();
        MetadataStore::update(&home, |metadata| {
            let entry = metadata.sessions.entry(sid.into()).or_default();
            entry.agent = Some(AgentKind::Claude);
            entry.cwd = Some(home.to_string_lossy().into_owned());
            entry.source_path = Some(transcript.to_string_lossy().into_owned());
        })
        .unwrap();
        let (bin, log) = (home.join("fake-claude"), home.join("fake-claude.log"));
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\nread -r line\nprintf '%s\\n%s\\n' \"$*\" \"$line\" > '{log}.tmp'\nmv '{log}.tmp' '{log}'\necho '{{\"type\":\"result\",\"is_error\":false}}'\n",
                log = log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (out, _events) = mpsc::unbounded_channel();
        let (disk, jobs) = std::sync::mpsc::channel::<crate::watcher::DiskJob>();
        std::thread::spawn(move || {
            while let Ok(job) = jobs.recv() {
                job();
            }
        });
        let process = ProcessManager::new(home.clone(), out);
        process.set_test_bin_override(Some(bin));
        let sessions = Sessions::new(home.clone(), Arc::clone(&process), disk);
        let due = ProactiveConfig {
            next_run_ms: Some(1),
            ..config("Watch failing CI")
        };
        save(&home, sid, &due).unwrap();
        let mut manager = ProactiveManager::new(home.clone(), process, sessions);

        // The background task finds the overdue check-in on its own.
        tokio::time::timeout(Duration::from_secs(20), async {
            while !log.exists() || load(&home, sid).is_none_or(|c| c.last_run_ms.is_none()) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the due check-in never reached the agent");
        let seen = std::fs::read_to_string(&log).unwrap();
        assert!(seen.contains("--permission-mode default"), "{seen}");
        assert!(seen.contains("[Multibot proactive] Scheduled"), "{seen}");
        assert!(seen.contains("Watch failing CI"), "{seen}");
        manager.shutdown().await;
        let _ = std::fs::remove_dir_all(home);
    }
}
