use super::*;

#[cfg(unix)]
struct KillTarget {
    pid: libc::pid_t,
    group: Option<libc::pid_t>,
    #[cfg(target_os = "linux")]
    started: String,
}

#[cfg(unix)]
impl KillTarget {
    fn capture(pid: u32, groups: &HashSet<u32>) -> Option<Self> {
        let pid = libc::pid_t::try_from(pid).ok()?;
        if pid <= 1 || pid as u32 == std::process::id() {
            return None;
        }
        let pgid = unsafe { libc::getpgid(pid) };
        Some(Self {
            pid,
            group: (pgid > 1 && groups.contains(&(pgid as u32))).then_some(pgid),
            #[cfg(target_os = "linux")]
            started: Self::identity(pid)?,
        })
    }

    #[cfg(target_os = "linux")]
    fn identity(pid: libc::pid_t) -> Option<String> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        if matches!(fields.next()?, "Z" | "X") {
            return None;
        }
        fields.nth(18).map(str::to_owned)
    }

    fn alive(&self) -> bool {
        #[cfg(target_os = "linux")]
        if Self::identity(self.pid).as_ref() != Some(&self.started) {
            return false;
        }
        unsafe { libc::kill(self.pid, 0) == 0 }
    }

    fn signal(&self, signal: libc::c_int) -> bool {
        if !self.alive() {
            return false;
        }
        // Only groups whose leader was an owned worker at capture time are eligible.
        let target = self
            .group
            .filter(|pgid| unsafe { libc::getpgid(self.pid) == *pgid })
            .map_or(self.pid, |pgid| -pgid);
        unsafe { libc::kill(target, signal) == 0 }
    }
}

/// How long Force Send waits for `agy acp` to end a cancelled turn before stopping the host. A
/// steer during the handshake is only read once it finishes, so this covers a cold boot (4-5 s).
const STEER_CANCEL_GRACE: Duration = Duration::from_secs(10);
/// How long Force Send waits for a stream-json turn to show it took its prompt before stopping
/// it anyway, so a hung boot cannot hold the forced prompt back. `agy acp` needs no such cap:
/// its handshake either sends the prompt or gives up on its own timeouts.
const DELIVERY_GRACE: Duration = Duration::from_secs(10);

/// A Force Send waiting for its target turn to take its prompt before stopping that turn.
pub(super) struct DeferredSteer {
    id: u64,
    /// `Starting` until the launch promotes, then the launched pid.
    pub(super) turn: ActiveTurn,
    agent: AgentKind,
}

/// Takes the steer waiting on `pid`'s turn. A turn that already ended or is stopping drops it.
pub(super) fn take_deferred_steer(
    state: &mut ProcessState,
    session_id: &str,
    pid: u32,
) -> Option<DeferredSteer> {
    if state.deferred_steers.get(session_id)?.turn != ActiveTurn::Running(pid) {
        return None;
    }
    let steer = state.deferred_steers.remove(session_id)?;
    state
        .active
        .get(session_id)
        .filter(|slot| slot.turn() == ActiveTurn::Running(pid) && slot.steerable())
        .map(|_| steer)
}

impl ProcessManager {
    /// Force Send hit a turn that has not taken its prompt yet. Stopping it now would lose that
    /// prompt, so the steer waits until the turn shows delivery, or the grace runs out.
    pub(super) fn defer_steer(
        self: &Arc<Self>,
        state: &mut ProcessState,
        session_id: &str,
        agent: AgentKind,
        turn: ActiveTurn,
    ) {
        if state
            .deferred_steers
            .get(session_id)
            .is_some_and(|steer| steer.turn == turn)
        {
            return;
        }
        let id = self.next_seq();
        state
            .deferred_steers
            .insert(session_id.into(), DeferredSteer { id, turn, agent });
        let mgr = Arc::clone(self);
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(DELIVERY_GRACE).await;
            let steer = {
                let mut state = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
                let due = state
                    .deferred_steers
                    .get(&session_id)
                    .and_then(|steer| match steer.turn {
                        ActiveTurn::Running(pid) if steer.id == id => Some(pid),
                        _ => None,
                    })
                    .filter(|pid| {
                        state
                            .active
                            .get(&session_id)
                            .and_then(ActiveSlot::running)
                            .is_some_and(|p| p.pid == *pid && !p.acp)
                    });
                due.and_then(|pid| take_deferred_steer(&mut state, &session_id, pid))
            };
            if let Some(steer) = steer {
                mgr.steer_turn(session_id, steer.agent, steer.turn).await;
            }
        });
    }

    /// `pid`'s turn took its prompt, so a Force Send waiting on it stops it now.
    pub(super) fn prompt_delivered(self: &Arc<Self>, session_id: &str, pid: u32) {
        let steer = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match state
                .active
                .get_mut(session_id)
                .and_then(ActiveSlot::running_mut)
            {
                Some(p) if p.pid == pid && !p.prompt_delivered => p.prompt_delivered = true,
                _ => return,
            }
            take_deferred_steer(&mut state, session_id, pid)
        };
        if let Some(steer) = steer {
            self.spawn_steer(session_id, steer);
        }
    }

    pub(super) fn spawn_steer(self: &Arc<Self>, session_id: &str, steer: DeferredSteer) {
        let mgr = Arc::clone(self);
        let session_id = session_id.to_string();
        tokio::spawn(async move {
            mgr.steer_turn(session_id, steer.agent, steer.turn).await;
        });
    }

    pub async fn interrupt_session(
        self: &Arc<Self>,
        session_id: String,
        agent: AgentKind,
    ) -> ServerEvent {
        self.interrupt_turn(session_id, agent, None, true).await
    }

    /// Force Send. An `agy acp` host cancels the turn in process and stays warm: the turn's
    /// `cancelled` answer runs `finish_acp_turn`, which drains the forced prompt over the same
    /// host. A host still in that turn after the grace gets the hard stop, and the forced prompt
    /// starts on a fresh one. Every other host is stopped right away.
    pub(super) async fn steer_turn(
        self: &Arc<Self>,
        session_id: String,
        agent: AgentKind,
        turn: ActiveTurn,
    ) {
        let token = self.next_seq();
        let cancelled = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // On a warm host the pid outlives the turn. An idle host or a non-forced queue front
            // means the turn already ended and the drain has or will send the forced prompt.
            let forced_waiting = state
                .queues
                .get(&session_id)
                .and_then(VecDeque::front)
                .is_some_and(|prompt| prompt.forcing);
            match state
                .active
                .get_mut(&session_id)
                .filter(|slot| slot.turn() == turn)
                .and_then(ActiveSlot::running_mut)
            {
                Some(p) if p.acp && !p.interrupted => {
                    if !p.busy || !forced_waiting {
                        return;
                    }
                    let sent = p
                        .stdin_tx
                        .as_ref()
                        .is_some_and(|tx| tx.send(agy_acp::CANCEL_TURN_FRAME.into()).is_ok());
                    if sent {
                        p.cancelling = Some(token);
                    }
                    sent
                }
                _ => false,
            }
        };
        if !cancelled {
            self.interrupt_turn(session_id, agent, Some(turn), false).await;
            return;
        }
        let mgr = Arc::clone(self);
        let grace = self.steer_cancel_grace();
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let stuck = {
                let mut state = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
                match state
                    .active
                    .get_mut(&session_id)
                    .and_then(ActiveSlot::running_mut)
                {
                    // Interrupted first, so a late answer can no longer drain onto this host.
                    Some(p) if p.cancelling == Some(token) => {
                        p.cancelling = None;
                        p.interrupted = true;
                        true
                    }
                    _ => false,
                }
            };
            if stuck {
                mgr.interrupt_turn(session_id, agent, Some(turn), false).await;
            }
        });
    }

    fn steer_cancel_grace(&self) -> Duration {
        #[cfg(test)]
        if let Some(grace) = *self
            .test_steer_cancel_grace
            .lock()
            .unwrap_or_else(|e| e.into_inner())
        {
            return grace;
        }
        STEER_CANCEL_GRACE
    }

    pub(super) async fn interrupt_turn(
        self: &Arc<Self>,
        session_id: String,
        agent: AgentKind,
        expected: Option<ActiveTurn>,
        emit_interrupted_event: bool,
    ) -> ServerEvent {
        let (pid, cancelled_launch, stop_workers, acp) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // A finishing turn may already have drained the forced prompt. Never cancel its replacement.
            if expected.is_some_and(|turn| {
                state.active.get(&session_id).map(ActiveSlot::turn) != Some(turn)
            }) {
                let event = ServerEvent::SessionInterrupted {
                    session_id,
                    ok: false,
                    detail: "active turn already ended".into(),
                };
                return if emit_interrupted_event {
                    self.emit_prompt_event(event)
                } else {
                    event
                };
            }
            self.clear_permissions(&mut state, &session_id);
            match state.active.get_mut(&session_id) {
                Some(ActiveSlot::Starting { .. }) => {
                    state.active.remove(&session_id);
                    (None, true, false, false)
                }
                Some(ActiveSlot::Running(p)) => {
                    let stop_workers = emit_interrupted_event
                        && (p.interrupted || (!p.busy && !p.awaiting_result));
                    p.interrupted = true;
                    p.cancelling = None;
                    if p.acp
                        && let Some(tx) = &p.stdin_tx
                    {
                        let _ = tx.send(agy_acp::INTERRUPT_FRAME.into());
                    }
                    p.stdin_tx = None;
                    (Some(p.pid), false, stop_workers, p.acp)
                }
                None => (None, false, emit_interrupted_event, false),
            }
        };
        let active = self.active_session_pids();
        let snapshot =
            crate::subworkers::snapshot_for_session(&self.home, &session_id, agent, &active);
        #[cfg(unix)]
        let protected: HashSet<_> = snapshot
            .primary_pids
            .iter()
            .chain(active.values())
            .copied()
            .chain([std::process::id()])
            .collect();
        // A reaper may already have launched the next queued turn during the snapshot.
        let mut primary = pid.map_or(snapshot.primary_pids, |pid| vec![pid]);
        primary.sort_unstable();
        primary.dedup();
        let mut chat_stopped = cancelled_launch;
        #[cfg(unix)]
        {
            for primary_pid in primary {
                let target = KillTarget::capture(primary_pid, &HashSet::new());
                let Some(target) = target else {
                    self.on_process_exit(&session_id, primary_pid);
                    continue;
                };
                let signal = if agent == AgentKind::Antigravity && !acp {
                    libc::SIGTERM
                } else {
                    libc::SIGINT
                };
                chat_stopped |= target.signal(signal);
                let mgr = Arc::clone(self);
                let sid = session_id.clone();
                tokio::spawn(async move {
                    let start = tokio::time::Instant::now();
                    let mut term_sent = false;
                    let mut kill_sent = false;
                    while target.alive() {
                        let elapsed = start.elapsed();
                        if elapsed >= Duration::from_millis(1500) && !kill_sent {
                            target.signal(libc::SIGKILL);
                            kill_sent = true;
                        } else if elapsed >= Duration::from_millis(500) && !term_sent {
                            target.signal(libc::SIGTERM);
                            term_sent = true;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    mgr.on_process_exit(&sid, primary_pid);
                });
            }
        }
        #[cfg(not(unix))]
        {
            let _ = acp;
            for primary_pid in primary {
                let delivered = Command::new("taskkill")
                    .args(["/F", "/PID", &primary_pid.to_string()])
                    .status()
                    .await
                    .is_ok_and(|s| s.success());
                chat_stopped |= delivered;
                if delivered || primary_pid == 0 {
                    self.on_process_exit(&session_id, primary_pid);
                }
            }
        }
        let mut stopped_workers = 0;
        if stop_workers {
            #[cfg(unix)]
            {
                let groups: HashSet<_> = snapshot
                    .worker_pids
                    .iter()
                    .copied()
                    .filter(|pid| {
                        *pid > 1
                            && unsafe { libc::getpgid(*pid as libc::pid_t) == *pid as libc::pid_t }
                            && !protected.iter().any(|owner| unsafe {
                                libc::getpgid(*owner as libc::pid_t) == *pid as libc::pid_t
                            })
                    })
                    .collect();
                let targets: Vec<_> = snapshot
                    .worker_pids
                    .iter()
                    .filter_map(|pid| KillTarget::capture(*pid, &groups))
                    .collect();
                let live_workers = snapshot
                    .workers
                    .iter()
                    .filter(|worker| targets.iter().any(|target| target.pid as u32 == worker.pid))
                    .count();
                let mut delivered = false;
                for target in &targets {
                    delivered |= target.signal(libc::SIGTERM);
                }
                if delivered {
                    stopped_workers = live_workers;
                }
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    for target in targets {
                        target.signal(libc::SIGKILL);
                    }
                });
            }
            #[cfg(not(unix))]
            for worker in &snapshot.workers {
                if Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &worker.pid.to_string()])
                    .status()
                    .await
                    .is_ok_and(|s| s.success())
                {
                    stopped_workers += 1;
                }
            }
        }
        if cancelled_launch {
            self.notify_session_working(&session_id, false);
            self.drain_next_queued(&session_id);
        }
        let detail = if stopped_workers > 0 {
            if chat_stopped {
                format!("Stopped chat and {stopped_workers} subworkers")
            } else {
                format!("Stopped {stopped_workers} subworkers")
            }
        } else if chat_stopped {
            if snapshot.workers.is_empty() {
                "Stopped chat".into()
            } else {
                format!(
                    "Stopped chat (press Stop again to stop {} subworkers)",
                    snapshot.workers.len()
                )
            }
        } else if pid.is_some() {
            "process already exited".into()
        } else {
            "no active hosted process for session".into()
        };
        let event = ServerEvent::SessionInterrupted {
            session_id,
            ok: chat_stopped || stopped_workers > 0,
            detail,
        };
        if emit_interrupted_event {
            self.emit_prompt_event(event)
        } else {
            event
        }
    }
}
