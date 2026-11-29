use super::*;

impl ProcessManager {
    pub(super) fn dispatch_prompt_native(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        is_new_session: bool,
        options: Option<&SessionOptions>,
    ) -> Result<String> {
        validate_options(agent, options)?;
        // Fast path: persistent hosted `agy` process already running with open stdin.
        if agent == AgentKind::Antigravity {
            let requested_options = options.cloned().unwrap_or_default();
            let previous = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if guard
                    .active
                    .get(session_id)
                    .is_some_and(|p| p.options != requested_options)
                {
                    guard.active.remove(session_id)
                } else {
                    None
                }
            };
            if let Some(mut previous) = previous {
                previous.stdin_tx.take();
                // The reaper is PID-guarded, so it cannot remove the replacement process.
                std::process::Command::new("kill")
                    .args(["-s", "TERM", &previous.pid.to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .context("terminate previous agy process")?;
            }
            let existing_tx = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(proc) = guard.active.get_mut(session_id)
                    && !proc.interrupted
                    && let Some(ref tx) = proc.stdin_tx
                {
                    proc.busy = true;
                    Some((
                        tx.clone(),
                        proc.source_path.clone(),
                        proc.pid,
                        proc.cwd.clone(),
                    ))
                } else {
                    None
                }
            };
            if let Some((tx, history_path, pid, proc_cwd)) = existing_tx {
                let wire = serde_json::to_string(&json!({
                    "event": "user",
                    "message": { "role": "user", "content": text }
                }))? + "\n";
                if tx.send(wire).is_ok() {
                    let effective_cwd = cwd.map(String::from).or(proc_cwd);
                    // `agy --conversation <uuid>` appends the turn to its own brain transcript.
                    // Mirroring the row into `~/.multibot/history/` would show it twice, and
                    // the desktop is watching whichever file the session actually lives in.
                    if history_path.starts_with(self.home.join(".multibot"))
                        && crate::providers::antigravity::resolve_transcript(
                            &self.home,
                            session_id,
                            &history_path,
                        ) == history_path
                    {
                        append_agy_user_row(
                            &history_path,
                            session_id,
                            effective_cwd.as_deref(),
                            text,
                            self.next_seq(),
                        )?;
                    }
                    return Ok(format!("dispatched agy stream-json (pid {pid})"));
                }
                // Channel closed — remove stale active entry (only if same pid) and fall through
                // to spawn fresh agy process without duplicating the user history row.
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if guard.active.get(session_id).is_some_and(|p| p.pid == pid) {
                    guard.active.remove(session_id);
                }
            }
        }

        let bin_name = match agent {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Antigravity => "agy",
            AgentKind::Shell => return Err(anyhow!("Use the embedded terminal for shell input")),
            AgentKind::Pi => "pi",
            AgentKind::Cursor => "cursor-agent",
        };
        let bin_path = self.resolve_agent_binary(bin_name);

        match agent {
            AgentKind::Shell => Err(anyhow!("Use the embedded terminal for shell input")),
            AgentKind::Claude => {
                let args = build_claude_args(session_id, text, is_new_session, options)?;
                let mut cmd = Command::new(&bin_path);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin());
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped());
                if let Some(dir) = cwd
                    && !dir.trim().is_empty()
                {
                    cmd.current_dir(dir);
                }
                let child = spawn_with_retry(&mut cmd)
                    .with_context(|| format!("spawning {}", bin_path.display()))?;
                let pid = child.id().unwrap_or(0);
                let source_path = self.resolve_session_source_path(session_id, agent, cwd);
                self.register_one_shot_child(
                    session_id.to_string(),
                    cwd.map(String::from),
                    source_path,
                    child,
                );
                Ok(format!("dispatched claude (pid {pid})"))
            }
            AgentKind::Codex => {
                let source_path = self.resolve_session_source_path(session_id, agent, cwd);
                let owned = source_path.starts_with(self.home.join(".multibot"));
                let metadata = MetadataStore::load(&self.home);
                let native_id = metadata
                    .get(session_id)
                    .and_then(|m| m.native_session_id.as_deref());
                let effective_is_new = is_new_session || (owned && native_id.is_none());
                let mut args = build_codex_args(
                    native_id.unwrap_or(session_id),
                    text,
                    effective_is_new,
                    options,
                )?;
                if owned {
                    args.insert(1, "--json".into());
                }
                let mut cmd = Command::new(&bin_path);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin());
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(if owned { Stdio::piped() } else { Stdio::null() })
                    .stderr(Stdio::piped());
                if let Some(dir) = cwd
                    && !dir.trim().is_empty()
                {
                    cmd.current_dir(dir);
                }
                let mut child = spawn_with_retry(&mut cmd)
                    .with_context(|| format!("spawning {}", bin_path.display()))?;
                let pid = child.id().unwrap_or(0);
                let source_path = self.resolve_session_source_path(session_id, agent, cwd);
                if owned {
                    if effective_is_new && !source_path.exists() {
                        append_history_record(
                            &source_path,
                            &json!({"type":"session_meta", "payload":{"id":session_id, "cwd":cwd}}),
                        )?;
                    }
                    append_history_record(
                        &source_path,
                        &json!({"type":"response_item", "payload":{"type":"message", "role":"user", "content":[{"type":"input_text", "text":text}]}}),
                    )?;
                    let stdout = child.stdout.take().expect("piped Codex stdout");
                    let stderr = child.stderr.take().expect("piped Codex stderr");
                    let mgr = Arc::clone(self);
                    let sid = session_id.to_string();
                    let sink = source_path.clone();
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .active
                        .insert(
                            sid.clone(),
                            ActiveProcess {
                                options: options.cloned().unwrap_or_default(),
                                pid,
                                cwd: cwd.map(String::from),
                                source_path,
                                stdin_tx: None,
                                busy: true,
                                interrupted: false,
                            },
                        );
                    tokio::spawn(async move {
                        let (summary, stderr_error) = tokio::join!(
                            read_harness_output(
                                stdout,
                                &mgr.home,
                                &sid,
                                &sink,
                                true,
                                AgentKind::Codex
                            ),
                            stream::read_codex_stderr(stderr),
                        );
                        let status = child.wait().await;
                        let interrupted = mgr
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .active
                            .get(&sid)
                            .is_some_and(|p| p.pid == pid && p.interrupted);
                        if !summary.wrote_reply
                            && !status.as_ref().ok().is_some_and(|s| s.success())
                            && !interrupted
                        {
                            let detail = summary
                                .last_error
                                .or(stderr_error.clone())
                                .unwrap_or_else(|| {
                                    let code = match &status {
                                        Ok(status) => status
                                            .code()
                                            .map_or_else(|| status.to_string(), |c| c.to_string()),
                                        Err(error) => error.to_string(),
                                    };
                                    format!("Codex exited with status {code}")
                                });
                            let _ = append_history_record(
                                &sink,
                                &json!({"type":"response_item", "payload":{"type":"message", "role":"assistant", "id":format!("codex-err-{pid}"), "content":[{"type":"output_text", "text":format!("Codex error: {detail}")}]}}),
                            );
                        }
                        mgr.report_child_failure(&sid, pid, status, stderr_error);
                        mgr.on_process_exit(&sid, pid);
                    });
                    return Ok(format!("dispatched codex (pid {pid})"));
                }
                self.register_one_shot_child(
                    session_id.to_string(),
                    cwd.map(String::from),
                    source_path,
                    child,
                );
                Ok(format!("dispatched codex (pid {pid})"))
            }
            AgentKind::Pi | AgentKind::Cursor => {
                if session_id.is_empty()
                    || !session_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err(anyhow!("invalid session id"));
                }
                let source_path = self.resolve_session_source_path(session_id, agent, cwd);
                let metadata = MetadataStore::load(&self.home);
                let native_id = metadata
                    .get(session_id)
                    .and_then(|m| m.native_session_id.as_deref());
                let mut args = build_pi_cursor_args(
                    agent,
                    session_id,
                    &source_path,
                    native_id,
                    text,
                    is_new_session,
                )?;
                if agent == AgentKind::Cursor
                    && matches!(
                        options.and_then(|o| o.permission),
                        None | Some(PermissionLevel::FullAccess)
                    )
                {
                    args.insert(0, "--force".into());
                }
                if agent == AgentKind::Pi {
                    if let Some(model) = options.and_then(|o| o.model.as_ref()) {
                        args.splice(0..0, ["--model".into(), model.clone()]);
                    }
                }
                let mut cmd = Command::new(&bin_path);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin());
                cmd.args(&args).stdin(Stdio::null()).stderr(Stdio::piped());
                if agent == AgentKind::Cursor {
                    cmd.stdout(Stdio::piped());
                } else {
                    cmd.stdout(Stdio::null());
                }
                if let Some(dir) = cwd.filter(|dir| !dir.trim().is_empty()) {
                    cmd.current_dir(dir);
                }
                if let Some(parent) = source_path
                    .parent()
                    .filter(|p| p.starts_with(self.home.join(".multibot")))
                {
                    std::fs::create_dir_all(parent)?;
                }
                let owned = source_path.starts_with(self.home.join(".multibot"));
                if agent == AgentKind::Pi && owned && !source_path.exists() {
                    append_history_record(
                        &source_path,
                        &json!({"type":"session", "version":3,
                        "id":session_id, "cwd":cwd, "timestamp":chrono::Utc::now().to_rfc3339()}),
                    )?;
                }
                let mut child = spawn_with_retry(&mut cmd)
                    .with_context(|| format!("spawning {}", bin_path.display()))?;
                let pid = child.id().unwrap_or(0);
                if agent == AgentKind::Cursor {
                    if owned
                        && let Err(err) = append_history_record(
                            &source_path,
                            &json!({"type":"user", "message":{"content":text}, "timestamp":chrono::Utc::now().to_rfc3339()}),
                        )
                    {
                        let _ = child.start_kill();
                        tokio::spawn(async move {
                            let _ = child.wait().await;
                        });
                        return Err(err);
                    }
                    let stdout = child.stdout.take().expect("piped Cursor stdout");
                    let stderr = child.stderr.take().expect("piped Cursor stderr");
                    let mgr = Arc::clone(self);
                    let sid = session_id.to_string();
                    let sink = source_path.clone();
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .active
                        .insert(
                            sid.clone(),
                            ActiveProcess {
                                options: options.cloned().unwrap_or_default(),
                                pid,
                                cwd: cwd.map(String::from),
                                source_path: sink.clone(),
                                stdin_tx: None,
                                busy: true,
                                interrupted: false,
                            },
                        );
                    tokio::spawn(async move {
                        let (_, stderr) = tokio::join!(
                            read_harness_output(
                                stdout,
                                &mgr.home,
                                &sid,
                                &sink,
                                owned,
                                AgentKind::Cursor
                            ),
                            stream::read_codex_stderr(stderr),
                        );
                        let status = child.wait().await;
                        mgr.report_child_failure(&sid, pid, status, stderr);
                        mgr.on_process_exit(&sid, pid);
                    });
                    return Ok(format!("dispatched Cursor (pid {pid})"));
                }
                self.register_one_shot_child(
                    session_id.to_string(),
                    cwd.map(String::from),
                    source_path,
                    child,
                );
                Ok(format!("dispatched {} (pid {pid})", agent.label()))
            }
            AgentKind::Antigravity => {
                let conversation = self.resolve_agy_conversation(session_id, is_new_session);
                let history_path = self.agy_history_sink(session_id, conversation.as_deref());

                let args = build_antigravity_args(conversation.as_deref(), options);

                let wire = serde_json::to_string(&json!({
                    "event": "user",
                    "message": { "role": "user", "content": text }
                }))? + "\n";

                let mut cmd = Command::new(&bin_path);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin());
                cmd.args(&args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                if let Some(dir) = cwd
                    && !dir.trim().is_empty()
                {
                    cmd.current_dir(dir);
                }

                let mut child = spawn_with_retry(&mut cmd)
                    .with_context(|| format!("spawning {}", bin_path.display()))?;
                let pid = child.id().unwrap_or(0);

                let io_setup = (|| -> Result<_> {
                    let stdin = child
                        .stdin
                        .take()
                        .ok_or_else(|| anyhow!("failed to capture agy stdin"))?;
                    let stdout = child
                        .stdout
                        .take()
                        .ok_or_else(|| anyhow!("failed to capture agy stdout"))?;
                    // Only a daemon-owned chat gets a daemon-written row; a native brain
                    // transcript is appended by `agy` itself.
                    if history_path.starts_with(self.home.join(".multibot")) {
                        append_agy_user_row(&history_path, session_id, cwd, text, self.next_seq())?;
                    }
                    Ok((stdin, stdout))
                })();

                let (stdin, stdout) = match io_setup {
                    Ok(pair) => pair,
                    Err(err) => {
                        let _ = child.start_kill();
                        tokio::spawn(async move {
                            let _ = child.wait().await;
                        });
                        return Err(err);
                    }
                };

                let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
                let _ = stdin_tx.send(wire);
                if let Some(conv_id) = conversation.as_deref()
                    && !history_path.starts_with(self.home.join(".multibot"))
                {
                    self.record_resumed_agy_session(conv_id, cwd, &history_path);
                }

                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.active.insert(
                        session_id.to_string(),
                        ActiveProcess {
                            options: options.cloned().unwrap_or_default(),
                            pid,
                            cwd: cwd.map(String::from),
                            source_path: history_path.clone(),
                            stdin_tx: Some(stdin_tx),
                            busy: true,
                            interrupted: false,
                        },
                    );
                }

                let mgr_stdin = Arc::clone(self);
                let sid_stdin = session_id.to_string();
                tokio::spawn(async move {
                    let mut writer = stdin;
                    while let Some(line) = stdin_rx.recv().await {
                        if writer.write_all(line.as_bytes()).await.is_err()
                            || writer.flush().await.is_err()
                        {
                            let removed = {
                                let mut state =
                                    mgr_stdin.state.lock().unwrap_or_else(|e| e.into_inner());
                                if state.active.get(&sid_stdin).is_some_and(|p| p.pid == pid) {
                                    state.active.remove(&sid_stdin);
                                    true
                                } else {
                                    false
                                }
                            };
                            if removed {
                                let _ = mgr_stdin.out_tx.send(ServerEvent::PromptStatus {
                                    session_id: sid_stdin.clone(),
                                    message_id: String::new(),
                                    status: "failed".into(),
                                    detail: "Antigravity stdin closed before delivery".into(),
                                });
                                mgr_stdin.notify_session_working(&sid_stdin, false);
                            }
                            break;
                        }
                    }
                });
                // Spawn stdout stream-json reader writing to `history_path`.
                let mgr_stdout = Arc::clone(self);
                let sid_stdout = session_id.to_string();
                let hp_stdout = history_path.clone();
                tokio::spawn(async move {
                    let mut acc = AgyStreamAccumulator::new();
                    let mut lines = BufReader::new(stdout).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                            continue;
                        };
                        let outputs = acc.feed_value(&val, Some(now_ms()), None);
                        for out in outputs {
                            let turn_ended = apply_agy_stream_output(
                                &mgr_stdout.home,
                                &sid_stdout,
                                &hp_stdout,
                                out,
                                mgr_stdout.next_seq(),
                            );
                            if turn_ended {
                                let matched_pid = {
                                    let mut guard =
                                        mgr_stdout.state.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(p) = guard.active.get_mut(&sid_stdout)
                                        && p.pid == pid
                                        && !p.interrupted
                                    {
                                        p.busy = false;
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if matched_pid {
                                    mgr_stdout.notify_session_working(&sid_stdout, false);
                                    mgr_stdout.drain_next_queued(&sid_stdout);
                                }
                            }
                        }
                    }
                });

                // Spawn child reaper to prevent zombies & drain any remaining queue on exit
                let mgr_reaper = Arc::clone(self);
                let sid_reaper = session_id.to_string();
                tokio::spawn(async move {
                    let mut child = child;
                    let _ = child.wait().await;
                    mgr_reaper.on_process_exit(&sid_reaper, pid);
                });

                Ok(format!("dispatched agy (pid {pid})"))
            }
        }
    }
}
