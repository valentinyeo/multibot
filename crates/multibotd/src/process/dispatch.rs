use super::*;

impl ProcessManager {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_prompt_native(
        self: &Arc<Self>,
        session_id: &str,
        agent: AgentKind,
        cwd: Option<&str>,
        text: &str,
        is_new_session: bool,
        options: Option<&SessionOptions>,
        token: u64,
    ) -> Result<String> {
        validate_options(agent, options)?;
        let bin_name = agent_binary_name(agent)
            .ok_or_else(|| anyhow!("Use the embedded terminal for shell input"))?;
        let bin_path = self.resolve_agent_binary(bin_name);
        if !bin_path.is_file() {
            return Err(anyhow!(
                "{} ({bin_name}) is not installed on this server",
                agent.label()
            ));
        }
        if let Some(dir) = cwd.filter(|dir| !dir.trim().is_empty())
            && !Path::new(dir).is_dir()
        {
            return Err(anyhow!("Working folder does not exist: {dir}"));
        }

        match agent {
            AgentKind::Shell => Err(anyhow!("Use the embedded terminal for shell input")),
            AgentKind::Claude => {
                let source_path = self.resolve_session_source_path(session_id, agent, cwd);
                let has_transcript =
                    source_path.is_file() && source_path.metadata().is_ok_and(|m| m.len() > 0);
                let (disabled, _) =
                    crate::providers::claude_permissions::detect_claude_permission_policy(
                        &self.home,
                        cwd.map(Path::new),
                    );
                let disabled = disabled
                    || self
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .claude_full_access_disabled;
                let metadata = MetadataStore::load(&self.home);
                let stored = metadata.get(session_id);
                let native_id = stored.and_then(|entry| entry.native_session_id.clone());
                let claude_session_id = native_id.as_deref().unwrap_or(session_id);
                // A model or effort picked earlier has to survive an app restart and a turn
                // sent from another device, so fall back to what this chat last persisted.
                let mut effective_options = options.cloned().unwrap_or_default();
                if effective_options.model.is_none() {
                    effective_options.model = stored.and_then(|m| m.model.clone());
                }
                if effective_options.effort.is_none() {
                    effective_options.effort = stored.and_then(|m| m.effort);
                }
                let picked_model = options.and_then(|o| o.model.clone()).filter(|model| {
                    stored.and_then(|m| m.model.as_deref()) != Some(model.as_str())
                });
                let picked_effort = options
                    .and_then(|o| o.effort)
                    .filter(|effort| stored.and_then(|m| m.effort) != Some(*effort));
                if picked_model.is_some() || picked_effort.is_some() {
                    let _ = MetadataStore::update(&self.home, |meta| {
                        let entry = meta.sessions.entry(session_id.to_string()).or_default();
                        if picked_model.is_some() {
                            entry.model = picked_model;
                        }
                        if picked_effort.is_some() {
                            entry.effort = picked_effort;
                        }
                    });
                }
                let explicit =
                    (!effective_options.is_default()).then_some(&effective_options);
                let args = build_claude_args(
                    claude_session_id,
                    is_new_session || !has_transcript,
                    explicit,
                    disabled,
                )?;
                let requested_bypass = args
                    .windows(2)
                    .any(|pair| pair == ["--permission-mode", "bypassPermissions"]);
                let mut cmd = Command::new(&bin_path);
                platform::apply_no_window(&mut cmd);
                cmd.kill_on_drop(true);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin())
                    .args(&args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                if let Some(dir) = cwd.filter(|dir| !dir.trim().is_empty()) {
                    cmd.current_dir(dir);
                }
                let mut child = spawn_with_retry(&mut cmd)
                    .with_context(|| format!("spawning {}", bin_path.display()))?;
                let pid = child.id().unwrap_or(0);
                let mut stdin = child.stdin.take().expect("piped Claude stdin");
                let stdout = child.stdout.take().expect("piped Claude stdout");
                let stderr = child.stderr.take().expect("piped Claude stderr");
                let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
                let wire = serde_json::to_string(
                    &json!({"type":"user", "message":{"role":"user", "content":text}}),
                )? + "\n";
                let _ = stdin_tx.send(wire);
                let mut child = self.promote_child(
                    session_id,
                    token,
                    ActiveProcess {
                        options: effective_options,
                        pid,
                        cwd: cwd.map(String::from),
                        source_path,
                        stdin_tx: Some(stdin_tx),
                        busy: true,
                        awaiting_result: false,
                        interrupted: false,
                        acp: false,
                        cancelling: None,
                        prompt_delivered: false,
                    },
                    child,
                )?;
                self.attach_claude_remote_control(session_id, &bin_path, cwd, Some(pid));
                let mgr_stdin = Arc::clone(self);
                let sid_stdin = session_id.to_string();
                tokio::spawn(async move {
                    while let Some(line) = stdin_rx.recv().await {
                        if stdin.write_all(line.as_bytes()).await.is_err()
                            || stdin.flush().await.is_err()
                        {
                            break;
                        }
                        // Claude reads stream-json stdin from the moment it starts.
                        mgr_stdin.prompt_delivered(&sid_stdin, pid);
                    }
                });
                let mgr = Arc::clone(self);
                let sid = session_id.to_string();
                tokio::spawn(async move {
                    let (status, stdout, stderr) = tokio::join!(
                        child.wait(),
                        mgr.read_claude_output(&sid, pid, stdout, requested_bypass),
                        stream::read_codex_stderr(stderr)
                    );
                    let detail = match (stdout, stderr) {
                        (Some(stdout), Some(stderr)) => Some(format!("{stdout}\n{stderr}")),
                        (stdout, stderr) => stdout.or(stderr),
                    };
                    mgr.report_child_failure(&sid, pid, status, detail);
                    mgr.on_process_exit(&sid, pid);
                });
                Ok(format!("dispatched claude (pid {pid})"))
            }
            AgentKind::Codex => {
                let source_path = self.resolve_session_source_path(session_id, agent, cwd);
                let owned = source_path.starts_with(self.home.join(".multibot"));
                let metadata = MetadataStore::load(&self.home);
                let stored = metadata.get(session_id);
                let native_id = stored.and_then(|m| m.native_session_id.clone());
                let has_transcript =
                    source_path.is_file() && source_path.metadata().is_ok_and(|m| m.len() > 0);
                let effective_is_new = is_new_session
                    || (owned && native_id.is_none())
                    || (!owned && native_id.is_none() && !has_transcript);
                // A daemon-owned chat names its thread in metadata; a native rollout is named
                // by the Codex thread id the session was discovered under.
                let thread = native_id.clone().or_else(|| {
                    (!owned && !effective_is_new).then(|| session_id.to_string())
                });
                // A model or effort picked earlier has to survive an app restart and a turn
                // sent from another device, so fall back to what this chat last persisted.
                let mut effective_options = options.cloned().unwrap_or_default();
                if effective_options.model.is_none() {
                    effective_options.model = stored.and_then(|m| m.model.clone());
                }
                if effective_options.effort.is_none() {
                    effective_options.effort = stored.and_then(|m| m.effort);
                }
                let picked_model = options.and_then(|o| o.model.clone()).filter(|model| {
                    stored.and_then(|m| m.model.as_deref()) != Some(model.as_str())
                });
                let picked_effort = options
                    .and_then(|o| o.effort)
                    .filter(|effort| stored.and_then(|m| m.effort) != Some(*effort));
                if picked_model.is_some() || picked_effort.is_some() {
                    let _ = MetadataStore::update(&self.home, |meta| {
                        let entry = meta.sessions.entry(session_id.to_string()).or_default();
                        if picked_model.is_some() {
                            entry.model = picked_model;
                        }
                        if picked_effort.is_some() {
                            entry.effort = picked_effort;
                        }
                    });
                }
                let explicit = (!effective_options.is_default()).then_some(&effective_options);
                if self.codex_app_server_enabled(&bin_path, session_id) {
                    return self.launch_codex_app_server(
                        session_id,
                        &bin_path,
                        cwd,
                        text,
                        explicit,
                        thread,
                        source_path,
                        token,
                    );
                }
                let mut args = build_codex_args(
                    native_id.as_deref().unwrap_or(session_id),
                    text,
                    effective_is_new,
                    explicit,
                )?;
                if owned {
                    args.insert(1, "--json".into());
                }
                let mut cmd = Command::new(&bin_path);
                platform::apply_no_window(&mut cmd);
                cmd.kill_on_drop(true);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin());
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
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
                    // Without this row the transcript never says which model ran, so the
                    // daemon and every device fall back to `~/.codex/config.toml`.
                    let (cfg_model, cfg_effort) =
                        crate::continuity::codex_config_defaults(&self.home);
                    let turn_model = effective_options.model.clone().or(cfg_model);
                    let turn_effort = effective_options
                        .effort
                        .map(|effort| effort_value(effort, true).to_string())
                        .or(cfg_effort);
                    if turn_model.is_some() || turn_effort.is_some() {
                        let mut payload = serde_json::Map::new();
                        if let Some(model) = &turn_model {
                            payload.insert("model".into(), json!(model));
                        }
                        if let Some(effort) = &turn_effort {
                            payload.insert("effort".into(), json!(effort));
                        }
                        append_history_record(
                            &source_path,
                            &json!({"type":"turn_context", "payload":payload}),
                        )?;
                    }
                    append_codex_user_row(&source_path, text)?;
                    let stdout = child.stdout.take().expect("piped Codex stdout");
                    let stderr = child.stderr.take().expect("piped Codex stderr");
                    let mgr = Arc::clone(self);
                    let sid = session_id.to_string();
                    let sink = source_path.clone();
                    child = self.promote_child(
                        session_id,
                        token,
                        ActiveProcess {
                            options: effective_options,
                            pid,
                            cwd: cwd.map(String::from),
                            source_path,
                            stdin_tx: None,
                            busy: true,
                            awaiting_result: false,
                            interrupted: false,
                            acp: false,
                            cancelling: None,
                            prompt_delivered: true,
                        },
                        child,
                    )?;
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
                        if let Some(text) = &summary.final_reply {
                            mgr.room_text(&sid, pid, text);
                        }
                        if summary.last_error.is_some() {
                            mgr.finish_room_turn(&sid, pid, false);
                        }
                        let status = child.wait().await;
                        let interrupted = mgr
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .active
                            .get(&sid)
                            .and_then(ActiveSlot::running)
                            .is_some_and(|p| p.pid == pid && p.interrupted);
                        if !summary.wrote_reply
                            && !status.as_ref().ok().is_some_and(|s| s.success())
                            && !interrupted
                        {
                            let detail = summary
                                .last_error
                                .clone()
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
                        mgr.record_turn_outcome(
                            &sid,
                            pid,
                            summary.last_error.is_none()
                                && status.as_ref().is_ok_and(|s| s.success()),
                            &format!(
                                "{}\n{}",
                                summary.last_error.as_deref().unwrap_or(""),
                                stderr_error.as_deref().unwrap_or("")
                            ),
                        );
                        mgr.report_child_failure(
                            &sid,
                            pid,
                            status,
                            summary.last_error.or(stderr_error),
                        );
                        mgr.on_process_exit(&sid, pid);
                    });
                    return Ok(format!("dispatched codex (pid {pid})"));
                }
                self.register_one_shot_child(
                    session_id.to_string(),
                    cwd.map(String::from),
                    source_path,
                    child,
                    token,
                )?;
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
                let args = build_pi_cursor_args(
                    agent,
                    session_id,
                    &source_path,
                    native_id,
                    text,
                    is_new_session,
                    options,
                )?;
                let mut cmd = Command::new(&bin_path);
                platform::apply_no_window(&mut cmd);
                cmd.kill_on_drop(true);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin());
                cmd.args(&args).stdin(Stdio::null()).stderr(Stdio::piped());
                cmd.stdout(Stdio::piped());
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
                    child = self.promote_child(
                        session_id,
                        token,
                        ActiveProcess {
                            options: options.cloned().unwrap_or_default(),
                            pid,
                            cwd: cwd.map(String::from),
                            source_path: sink.clone(),
                            stdin_tx: None,
                            busy: true,
                            awaiting_result: false,
                            interrupted: false,
                            acp: false,
                            cancelling: None,
                            prompt_delivered: true,
                        },
                        child,
                    )?;
                    tokio::spawn(async move {
                        let (summary, stderr) = tokio::join!(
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
                        if let Some(text) = &summary.final_reply {
                            mgr.room_text(&sid, pid, text);
                        }
                        if summary.last_error.is_some() {
                            mgr.finish_room_turn(&sid, pid, false);
                        }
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
                    token,
                )?;
                Ok(format!("dispatched {} (pid {pid})", agent.label()))
            }
            AgentKind::Antigravity => {
                let conversation = self.resolve_agy_conversation(session_id, is_new_session);
                let history_path = self.agy_history_sink(session_id, conversation.as_deref());
                if self.agy_acp_enabled(&bin_path, session_id, options) {
                    return self.launch_agy_acp(
                        session_id,
                        &bin_path,
                        cwd,
                        text,
                        options,
                        conversation,
                        history_path,
                        token,
                    );
                }

                let args = build_antigravity_args(conversation.as_deref(), options);

                let wire = serde_json::to_string(&json!({
                    "event": "user",
                    "message": { "role": "user", "content": text }
                }))? + "\n";

                let mut cmd = Command::new(&bin_path);
                platform::apply_no_window(&mut cmd);
                cmd.kill_on_drop(true);
                cmd.env("MULTIBOT_SESSION_ID", session_id)
                    .env("MULTIBOT_BIN", self.multibot_bin());
                cmd.args(&args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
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

                let stderr = child.stderr.take().expect("piped Antigravity stderr");
                let child = self.promote_child(
                    session_id,
                    token,
                    ActiveProcess {
                        options: options.cloned().unwrap_or_default(),
                        pid,
                        cwd: cwd.map(String::from),
                        source_path: history_path.clone(),
                        stdin_tx: Some(stdin_tx),
                        busy: true,
                        awaiting_result: true,
                        interrupted: false,
                        acp: false,
                        cancelling: None,
                        prompt_delivered: false,
                    },
                    child,
                )?;

                let mgr_stdin = Arc::clone(self);
                let sid_stdin = session_id.to_string();
                tokio::spawn(async move {
                    let mut writer = stdin;
                    let mut delivered = false;
                    while let Some(line) = stdin_rx.recv().await {
                        if writer.write_all(line.as_bytes()).await.is_err()
                            || writer.flush().await.is_err()
                        {
                            // Startup failures are reported by the reaper with CLI output.
                            if !delivered {
                                break;
                            }
                            let removed = {
                                let mut state =
                                    mgr_stdin.state.lock().unwrap_or_else(|e| e.into_inner());
                                if state
                                    .active
                                    .get(&sid_stdin)
                                    .and_then(ActiveSlot::running)
                                    .is_some_and(|p| p.pid == pid)
                                {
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
                                    preview: None,
                                });
                                mgr_stdin.notify_session_working(&sid_stdin, false);
                                mgr_stdin.drain_next_queued(&sid_stdin);
                            }
                            break;
                        }
                        delivered = true;
                    }
                });
                // Spawn stdout stream-json reader writing to `history_path`.
                let mgr_stdout = Arc::clone(self);
                let sid_stdout = session_id.to_string();
                let hp_stdout = history_path.clone();
                let stdout_task = tokio::spawn(async move {
                    let mut last_error = None;
                    let mut acc = AgyStreamAccumulator::new();
                    let mut reader = BufReader::new(stdout);
                    let mut line = Vec::new();
                    while stream::read_bounded_line(&mut reader, &mut line).await {
                        let raw = String::from_utf8_lossy(&line);
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                            last_error = Some(trimmed.chars().take(2048).collect());
                            continue;
                        };
                        // `agy` prints `init` as it boots, before it reads stdin.
                        if val.get("event").and_then(serde_json::Value::as_str) != Some("init") {
                            mgr_stdout.prompt_delivered(&sid_stdout, pid);
                        }
                        if let Some(error) = stream::output_error(&val) {
                            last_error = Some(error);
                        }
                        let outputs = acc.feed_value(&val, Some(now_ms()), None);
                        for out in outputs {
                            mgr_stdout.room_agy_output(&sid_stdout, pid, &out);
                            if let AgyStreamOutput::TurnEnded {
                                status,
                                fallback_message,
                            } = &out
                            {
                                mgr_stdout.record_turn_outcome(
                                    &sid_stdout,
                                    pid,
                                    status == "completed",
                                    &format!(
                                        "{}\n{}",
                                        last_error.take().unwrap_or_default(),
                                        fallback_message
                                            .as_ref()
                                            .map(|m| m.text.as_str())
                                            .unwrap_or("")
                                    ),
                                );
                                mgr_stdout.finish_room_turn(
                                    &sid_stdout,
                                    pid,
                                    status == "completed",
                                );
                            }
                            let signal = apply_agy_stream_output(
                                &mgr_stdout.home,
                                &sid_stdout,
                                &hp_stdout,
                                out,
                                mgr_stdout.next_seq(),
                            );
                            if !signal.response_finished && !signal.result_emitted {
                                continue;
                            }
                            let mut matched = false;
                            let mut background = false;
                            {
                                let mut guard =
                                    mgr_stdout.state.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(p) = guard
                                    .active
                                    .get_mut(&sid_stdout)
                                    .and_then(ActiveSlot::running_mut)
                                    && p.pid == pid
                                    && !p.interrupted
                                {
                                    // The reply landed, but `agy` may still be waiting on
                                    // background work and not reading stdin. Only `result`
                                    // ends the turn and frees the live stdin for the queue.
                                    background = p.busy && !signal.result_emitted;
                                    p.busy = false;
                                    if signal.result_emitted {
                                        p.awaiting_result = false;
                                    }
                                    matched = true;
                                }
                            }
                            if matched {
                                mgr_stdout.notify_session_working(&sid_stdout, false);
                                if signal.result_emitted {
                                    mgr_stdout.drain_next_queued(&sid_stdout);
                                } else if background {
                                    mgr_stdout.announce_background_wait(&sid_stdout);
                                }
                            }
                        }
                    }
                    last_error
                });

                // Spawn child reaper to prevent zombies & drain any remaining queue on exit
                let mgr_reaper = Arc::clone(self);
                let sid_reaper = session_id.to_string();
                tokio::spawn(async move {
                    let mut child = child;
                    let (status, stderr, stdout) =
                        tokio::join!(child.wait(), stream::read_codex_stderr(stderr), stdout_task);
                    mgr_reaper.report_child_failure(
                        &sid_reaper,
                        pid,
                        status,
                        match (stdout.ok().flatten(), stderr) {
                            (Some(stdout), Some(stderr)) => Some(format!("{stdout}\n{stderr}")),
                            (stdout, stderr) => stdout.or(stderr),
                        },
                    );
                    mgr_reaper.on_process_exit(&sid_reaper, pid);
                });

                Ok(format!("dispatched agy (pid {pid})"))
            }
        }
    }
}
