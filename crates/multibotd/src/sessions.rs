use crate::{process::ProcessManager, providers, watcher::DiskJob};
#[cfg(not(unix))]
use anyhow::bail;
use anyhow::{Result, ensure};
use multibot_proto::{AgentKind, SessionSummary};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_DEPTH: u8 = 4;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const DEPTH_TTL: Duration = Duration::from_secs(600);
const MAX_TRACKED: usize = 512;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT: u32 = 20;

#[derive(Clone)]
pub(crate) struct Sessions {
    home: PathBuf,
    manager: Arc<ProcessManager>,
    disk: std::sync::mpsc::Sender<DiskJob>,
    /// Depth of the last cross-session message each session received; its next send is one deeper.
    depths: Arc<Mutex<HashMap<String, (u8, Instant)>>>,
    /// Fixed-window message count per (sender, target) pair, so a runaway loop cannot flood a chat.
    rates: Arc<Mutex<RateWindows>>,
}

type RateWindows = HashMap<(String, String), (Instant, u32)>;

pub(crate) fn resolve<'a>(
    sessions: &'a [SessionSummary],
    target: &str,
    metadata: &providers::MetadataStore,
) -> Result<&'a SessionSummary> {
    if let Some(session) = sessions.iter().find(|s| s.id == target) {
        return Ok(session);
    }
    let aliases: Vec<_> = sessions
        .iter()
        .filter(|s| {
            metadata
                .get(&s.id)
                .and_then(|m| m.native_session_id.as_deref())
                == Some(target)
        })
        .collect();
    ensure!(aliases.len() <= 1, "Ambiguous native session ID {target}");
    if let Some(session) = aliases.first() {
        return Ok(session);
    }
    let exact = sessions.iter().any(|s| s.title == target);
    let mut matches = sessions.iter().filter(|s| {
        if exact {
            s.title == target
        } else {
            s.title.eq_ignore_ascii_case(target)
        }
    });
    let session = matches
        .next()
        .ok_or_else(|| anyhow::anyhow!("No live session named {target}"))?;
    ensure!(
        matches.next().is_none(),
        "Ambiguous session name {target}; use its session ID"
    );
    Ok(session)
}

impl Sessions {
    pub(crate) fn new(
        home: PathBuf,
        manager: Arc<ProcessManager>,
        disk: std::sync::mpsc::Sender<DiskJob>,
    ) -> Self {
        Self {
            home,
            manager,
            disk,
            depths: Default::default(),
            rates: Default::default(),
        }
    }

    pub(crate) async fn list(&self) -> Result<Vec<SessionSummary>> {
        let home = self.home.clone();
        let active = self.manager.active_session_ids();
        let connected = self.manager.connected_session_ids();
        let active_pids = self.manager.active_session_pids();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.disk
            .send(Box::new(move || {
                let metadata = providers::MetadataStore::load(&home);
                let archive = providers::ArchiveStore::load(&home);
                let live = providers::LiveActivity::load(&home);
                let workspaces =
                    crate::server_workspaces::ServerWorkspaceIndex::load_default_cached();
                let ctx = providers::DiscoveryContext {
                    active_session_ids: &active,
                    active_session_pids: &active_pids,
                    connected_session_ids: &connected,
                    metadata: &metadata,
                    archive: &archive,
                    live: &live,
                    include_archived: false,
                    server_workspaces: &workspaces,
                };
                let _ = tx.send(providers::discover_live_sessions_with_ctx(&home, 500, &ctx));
            }))
            .map_err(|_| anyhow::anyhow!("disk worker closed"))?;
        Ok(rx.await?)
    }

    #[cfg(unix)]
    pub(crate) async fn restart(
        &self,
        target: &str,
        handover_note: Option<String>,
    ) -> Result<(String, AgentKind, String)> {
        let sessions = self.list().await?;
        let metadata = providers::MetadataStore::load(&self.home);
        let current = resolve(&sessions, target, &metadata)?.clone();
        ensure!(
            current.agent != AgentKind::Shell,
            "Shell sessions cannot restart"
        );
        let page = crate::continuity::read_page(
            &self.home,
            &current.id,
            current.agent,
            std::path::Path::new(&current.source_path),
            None,
            None,
            Some(12),
            None,
        )?;
        let context = multibot_proto::HandoverContext::from_messages(&page.messages);
        let choice = multibot_proto::HarnessChoice {
            agent: current.agent,
            model: current.model.clone(),
            label: current.agent.label().into(),
        };
        let events = self.manager.event_sender();
        self.manager
            .switch_harness_with_note(
                &events,
                current.clone(),
                choice,
                context,
                handover_note,
            )
            .await?;
        Ok((
            current.id.clone(),
            current.agent,
            format!(
                "Restarted {} session {} in place",
                current.agent.label(),
                current.id
            ),
        ))
    }

    fn next_depth(&self, from: &str) -> Result<u8> {
        let mut depths = self.depths.lock().unwrap();
        depths.retain(|_, (_, time)| time.elapsed() < DEPTH_TTL);
        let depth = depths
            .get(from)
            .map_or(1, |(depth, _)| depth.saturating_add(1));
        ensure!(
            depth <= MAX_DEPTH,
            "Cross-session message depth limit ({MAX_DEPTH}) reached; ask the user to start a new turn"
        );
        Ok(depth)
    }

    /// Depth of one cross-session send, before the target's own bookkeeping.
    ///
    /// A message a human sent from Desktop or Android is a new user turn: it clears the
    /// sending chat's stale automated depth and opens a fresh chain at depth 1, whether the
    /// sender is a session on this daemon or a `host:id` from another one. Automated
    /// agent-to-agent sends keep climbing through `next_depth`.
    fn start_depth(&self, from: &str, from_user: bool) -> Result<u8> {
        if from_user {
            self.user_turn(from);
            return Ok(1);
        }
        self.next_depth(from)
    }

    /// Records that `target` received a message at `depth` from `from`.
    ///
    /// For a known session the target's depth is overwritten, not accumulated: unrelated
    /// fresh pings from different chats to one hub chat must not add up against each other,
    /// and a bot-to-bot loop still climbs one hop per reply through `next_depth`. An unknown
    /// sender has no user turn to reset it, so its messages keep stacking on the target,
    /// unless a human typed the mention, which overwrites the target's depth with its own.
    fn admit(
        &self,
        from: &str,
        target: &str,
        depth: u8,
        known_sender: bool,
        from_user: bool,
    ) -> Result<u8> {
        {
            let mut rates = self.rates.lock().unwrap();
            rates.retain(|_, (start, _)| start.elapsed() < RATE_WINDOW);
            let key = (from.to_owned(), target.to_owned());
            ensure!(
                rates.len() < MAX_TRACKED || rates.contains_key(&key),
                "Too many cross-session conversations"
            );
            let (_, count) = rates.entry(key).or_insert_with(|| (Instant::now(), 0));
            ensure!(
                *count < RATE_LIMIT,
                "Too many cross-session messages from {from} to {target}; wait a minute"
            );
            *count += 1;
        }
        let mut depths = self.depths.lock().unwrap();
        depths.retain(|_, (_, time)| time.elapsed() < DEPTH_TTL);
        // Never evict a live chain to make room: that would reset its loop guard.
        ensure!(
            depths.len() < MAX_TRACKED || depths.contains_key(target),
            "Too many cross-session conversations"
        );
        let depth = if known_sender || from_user {
            depth
        } else {
            depths
                .get(target)
                .map_or(depth, |(previous, _)| depth.max(previous.saturating_add(1)))
        };
        ensure!(
            (1..=MAX_DEPTH).contains(&depth),
            "Cross-session message depth limit reached; send a new user prompt to reset it"
        );
        depths.insert(target.to_owned(), (depth, Instant::now()));
        Ok(depth)
    }

    pub(crate) fn user_turn(&self, id: &str) {
        self.depths.lock().unwrap().remove(id);
    }

    #[cfg(unix)]
    pub(crate) async fn send(&self, from: &str, target: &str, text: &str) -> Result<String> {
        self.send_inner(from, target, text, false).await
    }

    /// A mention a human sent from Desktop or Android. It starts a fresh user turn at depth 1.
    pub(crate) async fn send_from_user(
        &self,
        from: &str,
        target: &str,
        text: &str,
    ) -> Result<String> {
        self.send_inner(from, target, text, true).await
    }

    async fn send_inner(
        &self,
        from: &str,
        target: &str,
        text: &str,
        from_user: bool,
    ) -> Result<String> {
        let sessions = self.list().await?;
        let metadata = providers::MetadataStore::load(&self.home);
        let from = if sessions.iter().any(|s| {
            s.id == from
                || s.title.eq_ignore_ascii_case(from)
                || metadata
                    .get(&s.id)
                    .and_then(|m| m.native_session_id.as_deref())
                    == Some(from)
        }) {
            resolve(&sessions, from, &metadata)?.id.as_str()
        } else {
            from
        };
        let depth = self.start_depth(from, from_user)?;
        let target = resolve(&sessions, target, &metadata)?;
        ensure!(
            from != target.id,
            "Cannot message the sending session itself"
        );
        ensure!(
            !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES,
            "Message must contain 1..={MAX_TEXT_BYTES} bytes"
        );
        #[cfg(unix)]
        if let Some(reply) = self
            .forward_to_owner(from, &target.id, text, depth, from_user)
            .await?
        {
            return Ok(reply);
        }
        self.deliver_with_sessions(from, target, text, depth, from_user, &sessions)
            .await
    }

    /// Delivers a message using a session list the caller already scanned.
    ///
    /// One full discovery sweep costs up to ~1.7s on a busy host, so `send` hands its own list
    /// in here instead of scanning a second time for the sender's title and depth bookkeeping.
    async fn deliver_with_sessions(
        &self,
        from: &str,
        target: &SessionSummary,
        text: &str,
        depth: u8,
        from_user: bool,
        sessions: &[SessionSummary],
    ) -> Result<String> {
        ensure!(
            (1..=MAX_DEPTH).contains(&depth),
            "Cross-session message depth limit reached"
        );
        ensure!(
            !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES,
            "Invalid message length"
        );
        ensure!(
            from != target.id && !from.chars().any(char::is_control) && from.len() <= 128,
            "Invalid sender"
        );
        ensure!(
            target.agent != AgentKind::Antigravity
                || !target.working
                || self.manager.connected_session_ids().contains(&target.id),
            "Antigravity session is busy outside this daemon; reconnect its owning Multibot session before sending"
        );
        let known_sender = sessions.iter().any(|s| s.id == from);
        let depth = self.admit(from, &target.id, depth, known_sender, from_user)?;
        let sender = sender_label(from, sessions);
        let envelope = cross_session_envelope(&sender, text, depth, from);
        if target.agent == AgentKind::Shell {
            #[cfg(unix)]
            {
                let status = tokio::process::Command::new("tmux")
                    .args([
                        "send-keys",
                        "-t",
                        &format!("={}:", target.id),
                        "-l",
                        "--",
                        &envelope,
                    ])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .status();
                let status = tokio::time::timeout(Duration::from_secs(5), status).await??;
                ensure!(status.success(), "tmux could not deliver message");
                let status = tokio::process::Command::new("tmux")
                    .args(["send-keys", "-t", &format!("={}:", target.id), "Enter"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .status();
                let status = tokio::time::timeout(Duration::from_secs(5), status).await??;
                ensure!(status.success(), "tmux could not submit message");
                return Ok(format!("Delivered to {}", target.id));
            }
            #[cfg(not(unix))]
            bail!("Shell messaging requires a Unix host");
        }
        self.manager
            .send_background_prompt(
                &target.id,
                target.agent,
                target.cwd.as_deref(),
                &envelope,
                None,
                None,
            )
            .await
            .map(|(detail, _)| detail)
    }
}

/// The sender name a receiver reads: the session's title and id, or the raw handle of a
/// caller that is not a session at all (a CLI invocation, a cron job).
fn sender_label(from: &str, sessions: &[SessionSummary]) -> String {
    sessions
        .iter()
        .find(|s| s.id == from)
        .map(|s| {
            format!(
                "{} ({})",
                s.title
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>(),
                s.id
            )
        })
        .unwrap_or_else(|| {
            if from.is_empty() {
                "CLI".into()
            } else {
                from.into()
            }
        })
}

/// Quotes a sender handle that carries whitespace, so the receiver's reply command keeps it as
/// one argument. `VPS Hetzner:8ba97a3b` becomes `"VPS Hetzner:8ba97a3b"`; a plain id stays as is.
pub(crate) fn format_reply_target(from: &str) -> String {
    if from.chars().any(char::is_whitespace) {
        format!(
            "\"{}\"",
            from.replace('\\', "\\\\").replace('"', "\\\"")
        )
    } else {
        from.to_string()
    }
}

/// Builds the envelope a receiving agent reads, including the exact command it replies with.
///
/// Without the hint a Claude receiver reaches for its own subagent-only `SendMessage` tool
/// and the answer never leaves the chat.
pub(crate) fn cross_session_envelope(sender: &str, text: &str, depth: u8, from: &str) -> String {
    let reply_hint = if !from.is_empty() && from != "CLI" {
        let reply_to = format_reply_target(from);
        format!(
            " Reply via `\"$MULTIBOT_BIN\" sessions send {reply_to} \"<message>\"` (list sessions with `\"$MULTIBOT_BIN\" sessions list`)."
        )
    } else {
        String::new()
    };
    format!(
        "[Message from {sender}]: {text}\n[Multibot cross-session depth {depth}/{MAX_DEPTH}; do not auto-reply without useful new information.{reply_hint}]"
    )
}

#[cfg(unix)]
mod socket;
#[cfg(unix)]
pub(crate) use socket::{Reply as OwnerReply, Request as UserOperation, SocketGuard, cli};

#[cfg(not(unix))]
#[allow(dead_code)]
pub(crate) enum UserOperation {
    UserSend {
        session_id: String,
        agent: AgentKind,
        text: String,
        cwd: Option<String>,
        options: Option<multibot_proto::SessionOptions>,
        client_request_id: Option<String>,
    },
    Steer {
        session_id: String,
        agent: AgentKind,
        text: String,
        cwd: Option<String>,
        options: Option<multibot_proto::SessionOptions>,
    },
    Interrupt {
        session_id: String,
    },
    ForceSendQueued {
        session_id: String,
        prompt_id: String,
    },
    CancelQueued {
        session_id: String,
        prompt_id: String,
    },
    ArchiveStop {
        session_id: String,
    },
}

#[cfg(not(unix))]
#[allow(dead_code)]
pub(crate) enum OwnerReply {
    PromptAccepted {
        detail: String,
        queue_id: Option<String>,
    },
    InterruptResult {
        ok: bool,
        detail: String,
    },
    PromptStatus {
        id: String,
        status: String,
        detail: String,
    },
    QueuedCancelled {
        cancelled: bool,
    },
    Stopped,
}

#[cfg(not(unix))]
impl Sessions {
    pub(crate) async fn forward_user_operation(
        &self,
        _session_id: &str,
        _operation: UserOperation,
    ) -> Result<Option<OwnerReply>> {
        Ok(None)
    }

    pub(crate) async fn is_owned_elsewhere(&self, _session_id: &str) -> Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_must_be_unique_but_ids_win() {
        let sessions = vec![
            SessionSummary {
                id: "a".into(),
                title: "Same".into(),
                ..Default::default()
            },
            SessionSummary {
                id: "b".into(),
                title: "Same".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            resolve(&sessions, "b", &providers::MetadataStore::default())
                .unwrap()
                .id,
            "b"
        );
        assert!(
            resolve(&sessions, "Same", &providers::MetadataStore::default())
                .unwrap_err()
                .to_string()
                .contains("Ambiguous")
        );
        assert!(resolve(&sessions, "missing", &providers::MetadataStore::default()).is_err());
        assert_eq!(
            resolve(&sessions[..1], "Same", &providers::MetadataStore::default())
                .unwrap()
                .id,
            "a"
        );
    }
    #[test]
    fn session_resolution_accepts_native_ids_and_case_insensitive_unique_titles() {
        let sessions = vec![
            SessionSummary {
                id: "owned".into(),
                title: "Postbox".into(),
                ..Default::default()
            },
            SessionSummary {
                id: "second".into(),
                title: "POSTBOX".into(),
                ..Default::default()
            },
        ];
        let mut metadata = providers::MetadataStore::default();
        metadata.sessions.insert(
            "owned".into(),
            providers::SessionMetaEntry {
                native_session_id: Some("native-id".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            resolve(&sessions, "native-id", &metadata).unwrap().id,
            "owned"
        );
        assert_eq!(
            resolve(&sessions, "Postbox", &metadata).unwrap().id,
            "owned"
        );
        assert!(
            resolve(&sessions, "postbox", &metadata)
                .unwrap_err()
                .to_string()
                .contains("Ambiguous")
        );
        assert_eq!(
            resolve(&sessions[..1], "postbox", &metadata).unwrap().id,
            "owned"
        );
    }

    #[test]
    fn cross_session_envelope_carries_the_real_reply_command() {
        let envelope = cross_session_envelope("Postbox (abc-123)", "ping", 2, "abc-123");
        assert!(envelope.contains("[Message from Postbox (abc-123)]: ping"));
        assert!(envelope.contains("depth 2/4"));
        assert!(
            envelope.contains("\"$MULTIBOT_BIN\" sessions send abc-123"),
            "{envelope}"
        );
        assert!(
            envelope.contains("\"$MULTIBOT_BIN\" sessions list"),
            "{envelope}"
        );
        // A CLI sender has no session to reply to, so no command is printed.
        for from in ["", "CLI"] {
            let envelope = cross_session_envelope("CLI", "ping", 1, from);
            assert!(!envelope.contains("sessions send"), "{from:?}: {envelope}");
        }
    }

    #[test]
    fn a_sender_with_a_space_in_its_name_replies_with_a_quoted_target() {
        let envelope =
            cross_session_envelope("Hub (abc-123)", "ping", 1, "VPS Hetzner:abc-123");
        assert!(
            envelope.contains("sessions send \"VPS Hetzner:abc-123\" \"<message>\""),
            "{envelope}"
        );
        // A plain local id keeps the unquoted command every existing chat has seen.
        assert_eq!(format_reply_target("abc-123"), "abc-123");
    }

    #[tokio::test]
    async fn cross_session_does_not_spawn_a_duplicate_for_unowned_busy_antigravity() {
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, _) = std::sync::mpsc::channel();
        let manager = ProcessManager::new(PathBuf::new(), out);
        let sessions = Sessions::new(PathBuf::new(), manager.clone(), disk);
        let target = SessionSummary {
            id: "unowned".into(),
            agent: AgentKind::Antigravity,
            working: true,
            ..Default::default()
        };
        let error = sessions
            .deliver_with_sessions("sender", &target, "Hello", 1, false, &[])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("busy outside this daemon"));
        assert!(manager.connected_session_ids().is_empty());
        assert!(sessions.depths.lock().unwrap().is_empty());
    }

    #[test]
    fn sender_label_reads_the_title_from_the_supplied_sessions() {
        let sessions = vec![SessionSummary {
            id: "sender".into(),
            title: "Postbox\u{7}".into(),
            ..Default::default()
        }];
        assert_eq!(sender_label("sender", &sessions), "Postbox (sender)");
        // A caller that is not a session keeps its own handle, and an empty one is the CLI.
        assert_eq!(sender_label("cron-job", &sessions), "cron-job");
        assert_eq!(sender_label("", &sessions), "CLI");
    }

    #[tokio::test]
    async fn delivery_reuses_the_caller_session_list_instead_of_rescanning() {
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, jobs) = std::sync::mpsc::channel();
        let sessions = Sessions::new(
            PathBuf::new(),
            ProcessManager::new(PathBuf::new(), out),
            disk,
        );
        let scanned = vec![SessionSummary {
            id: "sender".into(),
            title: "Postbox".into(),
            ..Default::default()
        }];
        let target = SessionSummary {
            id: "target".into(),
            agent: AgentKind::Shell,
            ..Default::default()
        };
        // A known sender keeps the depth it arrived with; an unknown one would stack on the target.
        sessions
            .depths
            .lock()
            .unwrap()
            .insert("target".into(), (1, Instant::now()));
        let _ = sessions
            .deliver_with_sessions("sender", &target, "Hello", 1, false, &scanned)
            .await;
        assert_eq!(
            sessions.depths.lock().unwrap().get("target").unwrap().0,
            1,
            "the sender must be resolved from the supplied list"
        );
        assert!(
            matches!(
                jobs.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ),
            "delivery must not trigger a second discovery scan"
        );
    }

    fn router() -> Sessions {
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let (disk, _) = std::sync::mpsc::channel();
        Sessions::new(
            PathBuf::new(),
            ProcessManager::new(PathBuf::new(), out),
            disk,
        )
    }

    /// One cross-session send as `send` performs it: depth from the sender, then delivery bookkeeping.
    fn hop(sessions: &Sessions, from: &str, target: &str) -> Result<u8> {
        let depth = sessions.start_depth(from, false)?;
        sessions.admit(from, target, depth, true, false)
    }

    /// One mention a human sent from Desktop or Android, as `send_from_user` performs it.
    /// A `host:id` sender lives on another daemon, so it is unknown here.
    fn user_mention(sessions: &Sessions, from: &str, target: &str) -> Result<u8> {
        let known_sender = !from.contains(':');
        let depth = sessions.start_depth(from, true)?;
        sessions.admit(from, target, depth, known_sender, true)
    }

    #[test]
    fn fresh_pings_from_many_chats_to_one_hub_chat_all_succeed() {
        let sessions = router();
        for from in ["poteto", "postbox", "hypertask", "multibot", "inne", "vcc"] {
            let depth = hop(&sessions, from, "Vstack Maintainer").unwrap();
            assert_eq!(depth, 1, "{from}");
        }
        // The same sender keeps briefing the hub after each new user prompt.
        for _ in 0..6 {
            sessions.user_turn("poteto");
            assert_eq!(hop(&sessions, "poteto", "Vstack Maintainer").unwrap(), 1);
        }
        // The hub's reply is one hop deeper than the brief it answers.
        assert_eq!(hop(&sessions, "Vstack Maintainer", "poteto").unwrap(), 2);
    }

    #[test]
    fn bot_ping_pong_stops_at_max_depth_and_user_turn_resets_it() {
        let sessions = router();
        let (mut from, mut target) = ("a", "b");
        for expected in 1..=MAX_DEPTH {
            assert_eq!(hop(&sessions, from, target).unwrap(), expected);
            std::mem::swap(&mut from, &mut target);
        }
        assert_eq!(from, "a");
        let error = hop(&sessions, "a", "b").unwrap_err();
        assert!(error.to_string().contains("depth limit"), "{error}");
        sessions.user_turn("a");
        assert_eq!(hop(&sessions, "a", "b").unwrap(), 1);
        assert_eq!(hop(&sessions, "b", "a").unwrap(), 2);
    }

    #[test]
    fn pair_rate_limit_stops_a_flood_without_blocking_other_senders() {
        let sessions = router();
        for _ in 0..RATE_LIMIT {
            assert_eq!(hop(&sessions, "a", "hub").unwrap(), 1);
        }
        let error = hop(&sessions, "a", "hub").unwrap_err();
        assert!(error.to_string().contains("Too many"), "{error}");
        assert_eq!(hop(&sessions, "c", "hub").unwrap(), 1);
        assert_eq!(hop(&sessions, "a", "other").unwrap(), 1);
    }

    #[test]
    fn admit_rejects_depths_outside_the_guard() {
        let sessions = router();
        assert!(sessions.admit("a", "b", 0, true, false).is_err());
        assert!(sessions.admit("a", "b", MAX_DEPTH + 1, true, false).is_err());
        assert!(sessions.depths.lock().unwrap().is_empty());
    }

    #[test]
    fn unknown_sender_stacks_on_its_target_because_nothing_resets_it() {
        let sessions = router();
        for expected in 1..=MAX_DEPTH {
            let depth = sessions.next_depth("external").unwrap();
            let admitted = sessions
                .admit("external", "hub", depth, false, false)
                .unwrap();
            assert_eq!(admitted, expected);
        }
        let depth = sessions.next_depth("external").unwrap();
        assert!(sessions
            .admit("external", "hub", depth, false, false)
            .is_err());
    }

    #[test]
    fn human_mention_resets_a_chat_saturated_by_automated_messages() {
        let sessions = router();
        // An automated ping-pong saturates both chats at MAX_DEPTH.
        let (mut from, mut target) = ("a", "b");
        for expected in 1..=MAX_DEPTH {
            assert_eq!(hop(&sessions, from, target).unwrap(), expected);
            std::mem::swap(&mut from, &mut target);
        }
        assert!(hop(&sessions, "a", "b")
            .unwrap_err()
            .to_string()
            .contains("depth limit"));
        // The human types `@b` in chat a: its stale depth clears and the mention starts at 1.
        assert_eq!(user_mention(&sessions, "a", "b").unwrap(), 1);
        // The automated reply climbs from there again and stops at MAX_DEPTH.
        assert_eq!(hop(&sessions, "b", "a").unwrap(), 2);
        assert_eq!(hop(&sessions, "a", "b").unwrap(), 3);
        assert_eq!(hop(&sessions, "b", "a").unwrap(), 4);
        let error = hop(&sessions, "a", "b").unwrap_err();
        assert!(error.to_string().contains("depth limit"), "{error}");
        // Another human @mention from Desktop opens a fresh chain again.
        assert_eq!(user_mention(&sessions, "a", "b").unwrap(), 1);
    }

    #[test]
    fn cross_host_human_mention_overwrites_a_saturated_target_depth() {
        let sessions = router();
        // Automated traffic leaves the hub chat sitting at MAX_DEPTH.
        assert_eq!(hop(&sessions, "hub", "poteto").unwrap(), 1);
        assert_eq!(hop(&sessions, "poteto", "hub").unwrap(), 2);
        assert_eq!(hop(&sessions, "hub", "poteto").unwrap(), 3);
        assert_eq!(hop(&sessions, "poteto", "hub").unwrap(), 4);
        // A human on another host mentions the hub: unknown sender, still a fresh chain.
        assert_eq!(user_mention(&sessions, "other-host:abc", "hub").unwrap(), 1);
        // The hub's automated reply climbs from the human's depth 1, not the stale 4.
        assert_eq!(hop(&sessions, "hub", "other-host:abc").unwrap(), 2);
    }
}
