use super::*;

fn validate_handover_context(context: &multibot_proto::HandoverContext) -> Result<()> {
    if context.turns.len() > 24
        || context
            .turns
            .iter()
            .map(|t| t.text.chars().count())
            .sum::<usize>()
            > 16_000
    {
        return Err(anyhow!("handover context exceeds limit"));
    }
    Ok(())
}

const FORK_SUFFIX: &str = " (fork)";

fn fork_title(source: &SessionSummary, requested: Option<&str>) -> String {
    requested.and_then(sanitize_title).unwrap_or_else(|| {
        let title =
            sanitize_title(&source.title).unwrap_or_else(|| source.agent.label().to_string());
        let base = title.strip_suffix(FORK_SUFFIX).unwrap_or(&title);
        let room = MAX_SESSION_TITLE_CHARS - FORK_SUFFIX.len();
        let base: String = base.chars().take(room).collect();
        format!("{}{FORK_SUFFIX}", base.trim_end())
    })
}

impl ProcessManager {
    /// Starts a second chat that continues `context` on the same agent. The source is only read,
    /// so it may even be in the middle of a turn.
    #[cold]
    #[inline(never)]
    pub(crate) fn fork_session(
        &self,
        source: SessionSummary,
        context: multibot_proto::HandoverContext,
        title: Option<String>,
        options: Option<SessionOptions>,
    ) -> Result<SessionSummary> {
        let agent = source.agent;
        if agent == AgentKind::Shell {
            return Err(anyhow!("Shell sessions cannot be forked"));
        }
        let cwd = source
            .cwd
            .clone()
            .ok_or_else(|| anyhow!("Chat has no working directory"))?;
        validate_cwd(&cwd).map_err(|e| anyhow!(e))?;
        validate_handover_context(&context)?;
        // `source.model` can be a transcript's display label, so only real picks are carried.
        let stored = MetadataStore::load(&self.home).get(&source.id).cloned();
        let picked = options.unwrap_or_default();
        let (mut options, _) = agent.carry_options_to(&SessionOptions {
            model: picked
                .model
                .or_else(|| stored.as_ref().and_then(|meta| meta.model.clone())),
            effort: picked
                .effort
                .or_else(|| stored.as_ref().and_then(|meta| meta.effort))
                .or(source.effort),
            permission: picked.permission,
        });
        if agent == AgentKind::Claude {
            options.model = options.model.as_deref().and_then(normalize_claude_model_arg);
        }
        validate_options(agent, Some(&options))?;

        let id = mint_uuid_v4(self.next_seq(), &cwd);
        let source_path = if agent == AgentKind::Codex {
            self.home
                .join(".multibot/codex")
                .join(format!("{id}.jsonl"))
        } else {
            self.resolve_session_source_path(&id, agent, Some(&cwd))
        };
        if let Some(parent) = source_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let ts = now_ms();
        let mut session = SessionSummary {
            id: id.clone(),
            agent,
            title: fork_title(&source, title.as_deref()),
            cwd: Some(cwd),
            source_path: source_path.to_string_lossy().into_owned(),
            updated_at_ms: ts,
            workspace: source.workspace.clone(),
            model: options.model.clone(),
            effort: options.effort,
            ..Default::default()
        };
        let handover = crate::continuity::Handover {
            previous: source,
            // The fork's transcript starts empty, so none of the source's bytes precede it.
            previous_end: 0,
            target: multibot_proto::HarnessChoice {
                agent,
                model: options.model,
                label: agent.label().into(),
            },
            context,
            started: false,
            previous_segments: Vec::new(),
            handover_note: None,
            is_fork: true,
        };
        crate::continuity::save(&self.home, &id, &handover)?;
        if let Err(err) = MetadataStore::update(&self.home, |metadata| {
            metadata.sessions.insert(
                id.clone(),
                SessionMetaEntry {
                    title: Some(session.title.clone()),
                    cwd: session.cwd.clone(),
                    agent: Some(agent),
                    source_path: Some(session.source_path.clone()),
                    native_session_id: None,
                    workspace: session.workspace.clone(),
                    archived: None,
                    last_human_input_ms: None,
                    model: session.model.clone(),
                    effort: session.effort,
                    updated_at_ms: ts,
                },
            );
        }) {
            crate::continuity::remove(&self.home, &id)?;
            return Err(err);
        }
        crate::providers::repo_favicon::populate(&self.home, std::slice::from_mut(&mut session));
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.apply_claude_permission_policy(&state, &mut session);
        Ok(session)
    }

    pub(crate) async fn switch_harness(
        self: &Arc<Self>,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        previous: SessionSummary,
        target: multibot_proto::HarnessChoice,
        context: multibot_proto::HandoverContext,
    ) -> Result<String> {
        self.switch_harness_with_note(reply, previous, target, context, None)
            .await
    }

    /// Returns the id the chat has now: a new one for another provider, the same one otherwise.
    pub(crate) async fn switch_harness_with_note(
        self: &Arc<Self>,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        previous: SessionSummary,
        mut target: multibot_proto::HarnessChoice,
        context: multibot_proto::HandoverContext,
        handover_note: Option<String>,
    ) -> Result<String> {
        if previous.agent == AgentKind::Shell || target.agent == AgentKind::Shell {
            return Err(anyhow!("Shell sessions cannot switch harness"));
        }
        if previous.working
            || self.is_session_busy(&previous.id)
            || self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queues
                .get(&previous.id)
                .is_some_and(|q| !q.is_empty())
        {
            return Err(anyhow!(
                "Wait for the current turn and queued prompts before switching"
            ));
        }
        let cwd = previous
            .cwd
            .as_deref()
            .ok_or_else(|| anyhow!("Chat has no working directory"))?;
        validate_cwd(cwd).map_err(|e| anyhow!(e))?;
        validate_handover_context(&context)?;
        if target.agent == AgentKind::Claude {
            target.model = target.model.as_deref().and_then(normalize_claude_model_arg);
        }
        validate_options(
            target.agent,
            Some(&SessionOptions {
                model: target.model.clone(),
                ..Default::default()
            }),
        )?;
        let bin_name = agent_binary_name(target.agent)
            .ok_or_else(|| anyhow!("Shell sessions cannot switch harness"))?;
        if !self.resolve_agent_binary(bin_name).is_file() {
            return Err(anyhow!(
                "{} ({bin_name}) is not installed on this server",
                target.agent.label()
            ));
        }
        let previous_page = crate::continuity::read_page(
            &self.home,
            &previous.id,
            previous.agent,
            Path::new(&previous.source_path),
            None,
            Some(1),
            Some(1),
            None,
        )?;
        if target.agent == previous.agent {
            let id = previous.id.clone();
            self.switch_harness_in_place(reply, previous, target, context, handover_note, previous_page)
                .await?;
            return Ok(id);
        }
        let id = mint_uuid_v4(self.next_seq(), cwd);
        let source_path = if target.agent == AgentKind::Codex {
            self.home
                .join(".multibot/codex")
                .join(format!("{id}.jsonl"))
        } else {
            self.resolve_session_source_path(&id, target.agent, Some(cwd))
        };
        if let Some(parent) = source_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut session = SessionSummary {
            id: id.clone(),
            // The new agent has saved nothing yet, so its CLI has nothing to resume.
            native_session_id: None,
            effective_permission: None,
            full_access_disabled: false,
            agent: target.agent,
            source_path: source_path.to_string_lossy().into_owned(),
            working: false,
            archived: false,
            archive_kill_process: false,
            model: target.model.clone(),
            effort: None,
            context_tokens: None,
            context_limit: None,
            // Filled in once the switch is saved and the schedule moved to this chat id.
            proactive: None,
            ..previous.clone()
        };
        let handover = crate::continuity::Handover {
            previous: previous.clone(),
            previous_end: previous_page.file_size,
            target,
            context,
            started: false,
            previous_segments: Vec::new(),
            handover_note: None,
            is_fork: false,
        };
        crate::continuity::save(&self.home, &id, &handover)?;
        let previous_meta = match MetadataStore::update(&self.home, |metadata| {
            let previous_meta = metadata.get(&previous.id).cloned();
            metadata
                .sessions
                .entry(previous.id.clone())
                .or_default()
                .archived = Some(true);
            metadata.sessions.insert(
                id.clone(),
                SessionMetaEntry {
                    title: Some(session.title.clone()),
                    cwd: session.cwd.clone(),
                    agent: Some(session.agent),
                    source_path: Some(session.source_path.clone()),
                    native_session_id: None,
                    workspace: session.workspace.clone(),
                    archived: None,
                    last_human_input_ms: None,
                    model: None,
                    effort: None,
                    updated_at_ms: now_ms(),
                },
            );
            previous_meta
        }) {
            Ok(previous_meta) => previous_meta,
            Err(err) => {
                crate::continuity::remove(&self.home, &id)?;
                return Err(err);
            }
        };
        if let Err(err) = ArchiveStore::update(&self.home, |archive| {
            archive.archived.insert(
                previous.id.clone(),
                ArchivedEntry {
                    kill_process: true,
                    archived_at_ms: now_ms(),
                    agent: Some(previous.agent),
                    source_path: Some(previous.source_path.clone()),
                },
            );
        }) {
            let rollback = MetadataStore::update(&self.home, |metadata| {
                metadata.sessions.remove(&id);
                if let Some(meta) = previous_meta {
                    metadata.sessions.insert(previous.id.clone(), meta);
                } else {
                    metadata.sessions.remove(&previous.id);
                }
            });
            crate::continuity::remove(&self.home, &id)?;
            rollback?;
            return Err(err);
        }
        // Before the first await: the scheduler deletes the schedule of an archived chat.
        crate::continuity::transfer_session_automation(&self.home, &previous.id, &id);
        session.proactive = crate::proactive::transfer_session(&self.home, &previous.id, &id)
            .unwrap_or_else(|err| {
                eprintln!("failed to move proactive schedule to {id}: {err:#}");
                None
            });
        self.stop_session(&previous.id).await;
        if previous.agent == AgentKind::Claude {
            self.stop_external_claude_processes(&previous.id).await;
        }
        let previous_id = previous.id.clone();
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.apply_claude_permission_policy(&state, &mut session);
        }
        let _ = reply.send(ServerEvent::HarnessSwitched { previous, session });
        let _ = reply.send(ServerEvent::SessionArchived {
            session_id: previous_id,
            archived: true,
        });
        Ok(id)
    }

    async fn switch_harness_in_place(
        self: &Arc<Self>,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        previous: SessionSummary,
        target: multibot_proto::HarnessChoice,
        context: multibot_proto::HandoverContext,
        handover_note: Option<String>,
        previous_page: crate::providers::HistoryPage,
    ) -> Result<()> {
        let cwd = previous
            .cwd
            .as_deref()
            .ok_or_else(|| anyhow!("Chat has no working directory"))?;
        let id = previous.id.clone();
        let existing_handover = crate::continuity::load(&self.home, &id)?;
        let rollback_handover = existing_handover.clone();
        let existing_meta = MetadataStore::load(&self.home).get(&id).cloned();
        let old_native = existing_meta
            .as_ref()
            .and_then(|entry| entry.native_session_id.clone());
        let epoch = existing_handover
            .as_ref()
            .map_or(1, |handover| handover.previous_segments.len() + 1);
        // A restarted fork still points at its source, which must stay visible.
        let is_fork = existing_handover
            .as_ref()
            .is_some_and(|handover| handover.is_fork);
        let fresh_native = (target.agent == AgentKind::Claude)
            .then(|| mint_uuid_v4(self.next_seq(), cwd));
        let new_source_path = match target.agent {
            AgentKind::Claude => {
                let sanitized = sanitize_claude_project_dir(cwd);
                self.home
                    .join(".claude")
                    .join("projects")
                    .join(sanitized)
                    .join(format!(
                        "{}.jsonl",
                        fresh_native.as_deref().unwrap_or(id.as_str())
                    ))
            }
            AgentKind::Codex => self
                .home
                .join(".multibot/codex")
                .join(format!("{id}-r{epoch}.jsonl")),
            AgentKind::Antigravity => self
                .home
                .join(".multibot/history")
                .join(format!("{id}-r{epoch}.jsonl")),
            AgentKind::Pi => self
                .home
                .join(".multibot/pi")
                .join(format!("{id}-r{epoch}.jsonl")),
            AgentKind::Cursor => self
                .home
                .join(".multibot/cursor")
                .join(format!("{id}-r{epoch}.jsonl")),
            AgentKind::Shell => return Err(anyhow!("Shell sessions cannot switch harness")),
        };
        if let Some(parent) = new_source_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut created_history_file = false;
        match target.agent {
            AgentKind::Claude => {}
            AgentKind::Codex => {
                let existed = new_source_path.exists();
                append_history_record(
                    &new_source_path,
                    &json!({"type":"session_meta", "payload":{"id":id, "cwd":cwd}}),
                )?;
                created_history_file = !existed;
            }
            AgentKind::Pi => {
                let existed = new_source_path.exists();
                append_history_record(
                    &new_source_path,
                    &json!({"type":"session", "version":3, "id":id, "cwd":cwd,
                        "timestamp":chrono::Utc::now().to_rfc3339()}),
                )?;
                created_history_file = !existed;
            }
            AgentKind::Antigravity | AgentKind::Cursor => {
                let existed = new_source_path.exists();
                append_history_record(
                    &new_source_path,
                    &json!({
                        "type": "multibot_meta",
                        "session_id": id,
                        "agent": target.agent,
                        "cwd": cwd,
                        "title": previous.title,
                        "created_at_ms": now_ms(),
                    }),
                )?;
                created_history_file = !existed;
            }
            AgentKind::Shell => {}
        }
        let previous_transcript = if previous.agent == AgentKind::Antigravity {
            crate::providers::antigravity::resolve_transcript(
                &self.home,
                &id,
                Path::new(&previous.source_path),
            )
        } else {
            PathBuf::from(&previous.source_path)
        };
        let current_file_len = previous_transcript
            .metadata()
            .map(|meta| meta.len())
            .unwrap_or(0);
        let frozen = crate::continuity::FrozenSegment {
            agent: previous.agent,
            source_path: previous.source_path.clone(),
            end_offset: previous_page.file_size,
            file_end: current_file_len,
        };
        let (previous_segments, previous_field) = match existing_handover {
            Some(existing) => {
                let mut segments = existing.previous_segments;
                segments.push(frozen);
                (segments, existing.previous)
            }
            None => (vec![frozen], previous.clone()),
        };
        let note = handover_note.or_else(|| crate::continuity::read_long_chat_note(&self.home, &id));
        let handover = crate::continuity::Handover {
            previous: previous_field,
            previous_end: previous_page.file_size,
            target,
            context,
            started: false,
            previous_segments,
            handover_note: note,
            is_fork,
        };
        if let Err(err) = crate::continuity::save(&self.home, &id, &handover) {
            if created_history_file {
                let _ = std::fs::remove_file(&new_source_path);
            }
            return Err(err);
        }
        let target_agent = handover.target.agent;
        let target_model = handover.target.model.clone();
        let source_string = new_source_path.to_string_lossy().into_owned();
        let update = MetadataStore::update(&self.home, |metadata| {
            let mut entry = metadata.get(&id).cloned().unwrap_or_default();
            entry.title = entry.title.or_else(|| Some(previous.title.clone()));
            entry.cwd = entry.cwd.or_else(|| previous.cwd.clone());
            entry.agent = Some(target_agent);
            entry.source_path = Some(source_string.clone());
            entry.native_session_id = fresh_native.clone();
            entry.workspace = entry.workspace.or_else(|| previous.workspace.clone());
            entry.last_human_input_ms = entry.last_human_input_ms.or(previous.last_human_input_ms);
            entry.archived = None;
            entry.model = target_model
                .clone()
                .or(entry.model)
                .or_else(|| previous.model.clone());
            entry.effort = entry.effort.or(previous.effort);
            entry.updated_at_ms = now_ms();
            metadata.sessions.insert(id.clone(), entry);
        });
        if let Err(err) = update {
            let _ = match rollback_handover {
                Some(restore) => crate::continuity::save(&self.home, &id, &restore),
                None => crate::continuity::remove(&self.home, &id),
            };
            if created_history_file {
                let _ = std::fs::remove_file(&new_source_path);
            }
            return Err(err);
        }
        crate::continuity::remove_long_chat_note(&self.home, &id);
        self.stop_session(&id).await;
        if previous.agent == AgentKind::Claude {
            self.stop_external_claude_processes(&id).await;
            if let Some(native) = old_native
                .as_deref()
                .filter(|native| *native != id.as_str())
            {
                self.stop_external_claude_processes(native).await;
            }
        }
        let mut session = SessionSummary {
            id: id.clone(),
            // The new agent has saved nothing yet, so its CLI has nothing to resume.
            native_session_id: None,
            agent: target_agent,
            source_path: source_string,
            working: false,
            archived: false,
            archive_kill_process: false,
            model: target_model.or_else(|| previous.model.clone()),
            effort: previous.effort,
            context_tokens: Some(0),
            context_limit: previous.context_limit,
            ..previous.clone()
        };
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.apply_claude_permission_policy(&state, &mut session);
        }
        let _ = reply.send(ServerEvent::HarnessSwitched { previous, session });
        Ok(())
    }

    pub async fn spawn_session(
        self: &Arc<Self>,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        agent: AgentKind,
        cwd: String,
        title: Option<String>,
        initial_prompt: Option<String>,
        options: Option<SessionOptions>,
    ) {
        if let Err(err) = validate_options(agent, options.as_ref()) {
            let _ = reply.send(ServerEvent::Error {
                code: "invalid_options".into(),
                message: err.to_string(),
            });
            return;
        }
        let cwd = if agent == AgentKind::Shell {
            shell::shell_cwd(&self.home, cwd)
        } else {
            cwd
        };
        if let Err(msg) = validate_cwd(&cwd) {
            let _ = reply.send(ServerEvent::Error {
                code: "invalid_cwd".to_string(),
                message: msg,
            });
            return;
        }

        let session_id = mint_uuid_v4(self.next_seq(), &cwd);
        let session_id = if agent == AgentKind::Shell {
            format!("term-{session_id}")
        } else {
            session_id
        };
        if agent == AgentKind::Shell && cfg!(windows) {
            let shell = options
                .and_then(|options| options.model)
                .and_then(|id| LocalWindowsShell::from_id(&id))
                .unwrap_or_default();
            self.record_win_shell(reply, session_id, cwd, title.as_deref(), shell);
            return;
        }
        let clean_title = title
            .as_deref()
            .and_then(sanitize_title)
            .unwrap_or_else(|| {
                Path::new(&cwd)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("New {} session", agent.label()))
            });

        #[cfg(unix)]
        if agent == AgentKind::Shell {
            let result = Command::new("tmux")
                .args([
                    "new-session",
                    "-d",
                    "-s",
                    &session_id,
                    "-c",
                    &cwd,
                    "-e",
                    &format!("MULTIBOT_SESSION_ID={session_id}"),
                    "-e",
                    &format!("MULTIBOT_BIN={}", self.multibot_bin().display()),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            if !result.is_ok_and(|status| status.success()) {
                let _ = reply.send(ServerEvent::Error {
                    code: "spawn_failed".into(),
                    message: "Could not create server shell with tmux".into(),
                });
                return;
            }
        }

        let source_path = if agent == AgentKind::Codex {
            self.home
                .join(".multibot/codex")
                .join(format!("{session_id}.jsonl"))
        } else {
            self.resolve_session_source_path(&session_id, agent, Some(&cwd))
        };
        let ts = now_ms();

        let mut created_history_file = false;
        if matches!(
            agent,
            AgentKind::Antigravity | AgentKind::Pi | AgentKind::Cursor | AgentKind::Codex
        ) {
            let existed_before = source_path.exists();
            if let Err(err) = append_history_record(
                &source_path,
                &if agent == AgentKind::Pi {
                    json!({"type":"session", "version":3, "id":session_id, "cwd":cwd,
                        "timestamp":chrono::Utc::now().to_rfc3339()})
                } else if agent == AgentKind::Codex {
                    json!({"type":"session_meta", "payload":{"id":session_id, "cwd":cwd}})
                } else {
                    json!({
                        "type": "multibot_meta",
                        "session_id": session_id,
                        "agent": agent,
                        "cwd": cwd,
                        "title": clean_title,
                        "created_at_ms": ts,
                    })
                },
            ) {
                if !existed_before {
                    let _ = std::fs::remove_file(&source_path);
                }
                let _ = reply.send(ServerEvent::Error {
                    code: "spawn_failed".to_string(),
                    message: format!("Failed to initialize {} history: {err}", agent.label()),
                });
                return;
            }
            created_history_file = !existed_before;
        }

        if let Err(err) = MetadataStore::update(&self.home, |meta| {
            meta.sessions.insert(
                session_id.clone(),
                SessionMetaEntry {
                    title: Some(clean_title.clone()),
                    cwd: Some(cwd.clone()),
                    agent: Some(agent),
                    source_path: Some(source_path.to_string_lossy().to_string()),
                    native_session_id: None,
                    workspace: None,
                    archived: None,
                    last_human_input_ms: None,
                    model: None,
                    effort: None,
                    updated_at_ms: ts,
                },
            );
        }) {
            if created_history_file {
                let _ = std::fs::remove_file(&source_path);
            }
            #[cfg(unix)]
            if agent == AgentKind::Shell {
                let _ = Command::new("tmux")
                    .args(["kill-session", "-t", &format!("={session_id}")])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            }
            let _ = reply.send(ServerEvent::Error {
                code: "spawn_failed".to_string(),
                message: format!("Failed to save session metadata: {err}"),
            });
            return;
        }

        let mut working = false;
        if let Some(prompt) = initial_prompt
            && agent != AgentKind::Shell
            && !prompt.trim().is_empty()
        {
            match self.submit_prompt(
                &session_id,
                agent,
                Some(&cwd),
                &prompt,
                true,
                options.as_ref(),
            ) {
                Ok((_, queued)) => {
                    working = queued.is_none();
                }
                Err(err) => {
                    // Roll back metadata entry AND newly created history file on spawn failure
                    if created_history_file {
                        let _ = std::fs::remove_file(&source_path);
                    }
                    let _ = MetadataStore::update(&self.home, |meta_rb| {
                        meta_rb.sessions.remove(&session_id);
                    });
                    let _ = reply.send(ServerEvent::Error {
                        code: "spawn_failed".to_string(),
                        message: format!("Failed to spawn {}: {err:#}", agent.label()),
                    });
                    return;
                }
            }
        }

        let mut summary = SessionSummary {
            id: session_id.clone(),
            agent,
            title: clean_title,
            cwd: Some(cwd),
            source_path: source_path.to_string_lossy().to_string(),
            updated_at_ms: ts,
            working,
            workspace: crate::server_workspaces::ServerWorkspaceIndex::load_default_cached()
                .workspace_for(&session_id)
                .map(str::to_string),
            ..Default::default()
        };
        crate::providers::repo_favicon::populate(&self.home, std::slice::from_mut(&mut summary));
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.apply_claude_permission_policy(&state, &mut summary);
        let _ = reply.send(ServerEvent::SessionSpawned { session: summary });
    }

    pub fn rename_session(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
        agent: AgentKind,
        source_path: String,
        title: String,
    ) {
        let Some(clean_title) = sanitize_title(&title) else {
            let _ = reply.send(ServerEvent::Error {
                code: "invalid_title".to_string(),
                message: "Session title cannot be blank".to_string(),
            });
            return;
        };

        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(err) = MetadataStore::update(&self.home, |meta| {
            let entry = meta.sessions.entry(session_id.clone()).or_default();
            entry.title = Some(clean_title.clone());
            entry.agent = Some(agent);
            if !source_path.trim().is_empty() {
                entry.source_path = Some(source_path.clone());
            }
            entry.updated_at_ms = now_ms();
        }) {
            let _ = reply.send(ServerEvent::Error {
                code: "rename_failed".to_string(),
                message: format!("Failed to save session metadata: {err}"),
            });
            return;
        }

        if agent == AgentKind::Claude && !ArchiveStore::load(&self.home).is_archived(&session_id) {
            self.remote_control.rename(&session_id, &clean_title);
        }
        drop(state);

        // Mirror the name into the harness so the same chat reads the same title there.
        // Best-effort: native storage that is missing or foreign never fails the rename.
        let native_session_id = MetadataStore::load(&self.home)
            .get(&session_id)
            .and_then(|entry| entry.native_session_id.clone());
        self.sync_harness_rename(
            &session_id,
            agent,
            &source_path,
            &clean_title,
            native_session_id.as_deref(),
        );

        let meta = MetadataStore::load(&self.home);
        let archive = ArchiveStore::load(&self.home);
        let live = LiveActivity::load(&self.home);
        let active_ids = self.active_session_ids();
        let connected_ids = self.connected_session_ids();
        let server_workspaces =
            crate::server_workspaces::ServerWorkspaceIndex::load_default_cached();
        let ctx = DiscoveryContext {
            active_session_ids: &active_ids,
            active_session_pids: &self.active_session_pids(),
            connected_session_ids: &connected_ids,
            metadata: &meta,
            archive: &archive,
            live: &live,
            include_archived: true,
            server_workspaces: &server_workspaces,
        };

        let path = Path::new(&source_path);
        let mut session = if path.is_file() {
            let mtime_ms = path
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(system_time_ms)
                .unwrap_or_else(now_ms);
            summarize_session_by_agent(agent, path, mtime_ms, &ctx)
        } else {
            SessionSummary {
                id: session_id.clone(),
                agent,
                // `clean_title` was just written to `metadata.json`, so the manual rename is
                // authoritative and outranks any legacy name.
                title: clean_title,
                cwd: meta.get(&session_id).and_then(|e| e.cwd.clone()),
                source_path,
                updated_at_ms: now_ms(),
                working: active_ids.contains(&session_id),
                archived: archive.is_archived(&session_id),
                workspace: server_workspaces
                    .workspace_for(&session_id)
                    .map(str::to_string),
                ..Default::default()
            }
        };

        crate::providers::repo_favicon::populate(&self.home, std::slice::from_mut(&mut session));
        self.send_session_updated(reply, session);
    }

    pub(crate) fn set_session_options(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
        agent: AgentKind,
        source_path: Option<String>,
        options: SessionOptions,
    ) {
        if let Err(err) = validate_options(agent, Some(&options)) {
            let _ = reply.send(ServerEvent::Error {
                code: "invalid_options".to_string(),
                message: err.to_string(),
            });
            return;
        }
        if let Err(err) = MetadataStore::update(&self.home, |meta| {
            let entry = meta.sessions.entry(session_id.clone()).or_default();
            entry.agent = Some(agent);
            if options.model.is_some() {
                entry.model = options.model.clone();
            }
            if options.effort.is_some() {
                entry.effort = options.effort;
            }
        }) {
            let _ = reply.send(ServerEvent::Error {
                code: "set_options_failed".to_string(),
                message: format!("Failed to save session metadata: {err}"),
            });
            return;
        }

        let Some(source_path) = source_path.filter(|path| !path.trim().is_empty()) else {
            return;
        };
        let path = Path::new(&source_path);
        if !path.is_file() {
            return;
        }
        let session = self.summarize_now(agent, path);
        self.send_session_updated(reply, session);
    }

    /// The sidebar row for one transcript as discovery would build it right now.
    pub(crate) fn summarize_now(&self, agent: AgentKind, path: &Path) -> SessionSummary {
        let meta = MetadataStore::load(&self.home);
        let archive = ArchiveStore::load(&self.home);
        let live = LiveActivity::load(&self.home);
        let active_ids = self.active_session_ids();
        let active_pids = self.active_session_pids();
        let connected_ids = self.connected_session_ids();
        let server_workspaces =
            crate::server_workspaces::ServerWorkspaceIndex::load_default_cached();
        let ctx = DiscoveryContext {
            active_session_ids: &active_ids,
            active_session_pids: &active_pids,
            connected_session_ids: &connected_ids,
            metadata: &meta,
            archive: &archive,
            live: &live,
            include_archived: true,
            server_workspaces: &server_workspaces,
        };
        let mtime_ms = path
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .map(system_time_ms)
            .unwrap_or_else(now_ms);
        let mut session = summarize_session_by_agent(agent, path, mtime_ms, &ctx);
        crate::providers::repo_favicon::populate(&self.home, std::slice::from_mut(&mut session));
        session
    }

    pub async fn archive_session(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
        agent: AgentKind,
        source_path: String,
        kill_process: bool,
    ) {
        // A local Windows shell has no tmux session to kill, and keeps its record so that
        // reopening it brings back the same folder and program.
        if agent == AgentKind::Shell
            && kill_process
            && LocalWindowsShell::from_source_path(&source_path).is_none()
        {
            #[cfg(unix)]
            {
                let mut command = Command::new("tmux");
                if let Ok(tmux) = std::env::var("TMUX")
                    && let Some(socket) = tmux.split(',').next().filter(|s| !s.is_empty())
                {
                    command.args(["-S", socket]);
                }
                let result = command
                    .env_remove("TMUX")
                    .args(["kill-session", "-t", &format!("={session_id}")])
                    .stdin(Stdio::null())
                    .output()
                    .await;
                match result {
                    Ok(output) if output.status.success() => {}
                    Ok(output) => {
                        let error = String::from_utf8_lossy(&output.stderr);
                        // A shell can exit between discovery and the dissolve request.
                        if !error.contains("can't find session")
                            && !error.contains("no server running")
                            && !error.contains("No such file or directory")
                        {
                            let _ = reply.send(ServerEvent::Error {
                                code: "archive_failed".into(),
                                message: format!("Could not kill server shell {session_id}: {error}"),
                            });
                            return;
                        }
                    }
                    Err(err) => {
                        let _ = reply.send(ServerEvent::Error {
                            code: "archive_failed".into(),
                            message: format!("Could not kill server shell {session_id}: {err}"),
                        });
                        return;
                    }
                }
            }
            if let Err(err) = MetadataStore::update(&self.home, |metadata| {
                metadata.sessions.remove(&session_id);
            }) {
                let _ = reply.send(ServerEvent::Error {
                    code: "archive_failed".into(),
                    message: format!("Failed to remove shell metadata: {err}"),
                });
                return;
            }
        }
        // HARD RULE: NEVER delete or modify the underlying `.jsonl` transcript file!
        if let Err(err) = ArchiveStore::update(&self.home, |archive| {
            archive.archived.insert(
                session_id.clone(),
                ArchivedEntry {
                    kill_process,
                    archived_at_ms: now_ms(),
                    agent: Some(agent),
                    source_path: if source_path.trim().is_empty() {
                        None
                    } else {
                        Some(source_path)
                    },
                },
            );
        }) {
            let _ = reply.send(ServerEvent::Error {
                code: "archive_failed".to_string(),
                message: format!("Failed to persist archive state: {err}"),
            });
            return;
        }
        self.remote_control.stop(&session_id).await;
        if let Err(err) = MetadataStore::update(&self.home, |metadata| {
            metadata
                .sessions
                .entry(session_id.clone())
                .or_default()
                .archived = Some(true);
        })
        .and_then(|_| self.clear_session_queue(&session_id))
        {
            let _ = reply.send(ServerEvent::Error {
                code: "archive_failed".into(),
                message: format!("Failed to persist archive state or clear queue: {err}"),
            });
            return;
        }
        if kill_process {
            self.stop_session(&session_id).await;
            if agent == AgentKind::Claude {
                self.stop_external_claude_processes(&session_id).await;
            }
        } else {
            self.unload_idle_agy_acp_host(&session_id);
        }
        let _ = reply.send(ServerEvent::SessionArchived {
            session_id,
            archived: true,
        });
    }

    fn clear_session_queue(&self, session_id: &str) -> Result<()> {
        let cancelled_ids = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cancelled: Vec<String> = guard
                .queues
                .remove(session_id)
                .into_iter()
                .flatten()
                .chain(guard.dispatching.remove(session_id))
                .map(|p| p.message_id)
                .collect();
            queue_store::save(&self.home, session_id, &VecDeque::new())?;
            self.publish_queue_snapshot(&guard, session_id);
            cancelled
        };

        for mid in cancelled_ids {
            let _ = self.out_tx.send(ServerEvent::PromptStatus {
                session_id: session_id.to_string(),
                message_id: mid,
                status: "cancelled".to_string(),
                detail: "session archived".to_string(),
                preview: None,
            });
        }

        Ok(())
    }

    pub(crate) async fn stop_session(&self, session_id: &str) {
        if let Err(err) = self.clear_session_queue(session_id) {
            eprintln!("failed to clear prompt queue for {session_id}: {err:#}");
        }
        let pid_opt = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.clear_permissions(&mut guard, session_id);
            guard
                .active
                .remove(session_id)
                .and_then(|slot| slot.running().map(|p| p.pid))
        };
        self.remote_control.stop(session_id).await;
        if let Some(pid) = pid_opt
            && pid > 0
        {
            platform::terminate_pid_after_grace(pid, Duration::from_millis(200)).await;
        }
    }

    pub fn unarchive_session(
        &self,
        reply: &mpsc::UnboundedSender<ServerEvent>,
        session_id: String,
    ) {
        if let Err(err) = MetadataStore::update(&self.home, |metadata| {
            metadata
                .sessions
                .entry(session_id.clone())
                .or_default()
                .archived = Some(false);
        })
        .and_then(|_| {
            ArchiveStore::update(&self.home, |archive| {
                archive.archived.remove(&session_id);
            })
        }) {
            let _ = reply.send(ServerEvent::Error {
                code: "unarchive_failed".to_string(),
                message: format!("Failed to persist unarchive state: {err}"),
            });
            return;
        }
        let _ = reply.send(ServerEvent::SessionArchived {
            session_id,
            archived: false,
        });
    }
}
