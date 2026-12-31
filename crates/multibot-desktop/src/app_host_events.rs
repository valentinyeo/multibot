use super::*;

/// The peer hosts a daemon should learn about, so `multibotd sessions` can reach a chat running
/// on another VPS. The connected host itself is left out: it already knows where it lives.
/// Hosts that point at the same endpoint are collapsed to the first configured one.
///
/// The daemon on this computer is no SSH host, so it learns about all of them. Its name is the one
/// the laptop's bridge registers with, because the servers send replies back to that name.
pub(crate) fn build_sync_peers_request(
    host_label: &str,
    ssh_hosts: &[multibot_core::SshHostConfig],
) -> Option<ClientRequest> {
    fn endpoint(host: &multibot_core::SshHostConfig) -> (String, String, u16) {
        (host.hostname.to_ascii_lowercase(), host.user.clone(), host.port)
    }
    let is_local = host_label == "localhost";
    let (self_name, self_endpoint) = if is_local {
        if ssh_hosts.is_empty() {
            return None;
        }
        (multibot_proto::local_machine_name(), None)
    } else {
        let self_host = ssh_hosts.iter().find(|host| {
            host.name.eq_ignore_ascii_case(host_label)
                || host.hostname.eq_ignore_ascii_case(host_label)
        })?;
        (self_host.name.clone(), Some(endpoint(self_host)))
    };
    let mut seen = std::collections::HashSet::new();
    let peers = ssh_hosts
        .iter()
        .filter(|host| Some(endpoint(host)) != self_endpoint)
        .filter(|host| seen.insert(endpoint(host)))
        .map(|host| multibot_proto::PeerHost {
            name: host.name.clone(),
            hostname: host.hostname.clone(),
            user: host.user.clone(),
            port: host.port,
            // A key path only means something on this computer.
            identity_file: host
                .identity_file
                .as_deref()
                .map(str::trim)
                .filter(|path| is_local && !path.is_empty())
                .map(str::to_owned),
        })
        .collect();
    Some(ClientRequest::SyncPeers { self_name, peers })
}

impl SharedAppStore {
    /// Shares the SSH hosts again with every connected daemon, after the user or account sync
    /// changed them. A daemon from another build gets them when it reconnects.
    pub(crate) fn share_peer_hosts(&self) {
        for (label, entry) in &self.host_connections {
            if !entry.is_bridge()
                && entry.daemon_version.as_deref() == Some(multibot_proto::build_version())
                && let Some(tx) = &entry.daemon_tx
                && let Some(request) = build_sync_peers_request(label, &self.settings.ssh_hosts)
            {
                let _ = tx.send(request);
            }
        }
    }
}

/// The workspace fields a single `SessionUpdated` can write for one session.
pub(crate) fn session_workspace_state(
    store: &multibot_core::workspaces::WorkspaceStore,
    key: &str,
) -> (
    Option<multibot_core::workspaces::SessionMeta>,
    Option<multibot_core::workspaces::WaitingEntry>,
) {
    (
        store.session_meta.get(key).cloned(),
        store.waiting_sessions.get(key).cloned(),
    )
}

impl MultibotView {
    pub(crate) fn workspace_folders_changed(&mut self, cx: &mut Context<Self>) {
        let sessions = if cx.has_global::<SharedAppStore>()
            && !cx.global::<SharedAppStore>().host_sessions.is_empty()
        {
            cx.global::<SharedAppStore>().host_sessions.clone()
        } else {
            self.session_inputs()
                .into_iter()
                .map(|input| (input.host.to_string(), input.summary.clone()))
                .collect()
        };
        self.sidebar_state.workspace_store.reconcile_live_sessions(
            sessions
                .iter()
                .map(|(host, summary)| (host.as_str(), summary)),
        );
        if let Some(store) = cx.try_global::<SharedAppStore>() {
            crate::rooms::place_rooms_with_members(
                &mut self.sidebar_state.workspace_store,
                &store.host_rooms,
            );
        }
        self.cleanup_unmounted_surface_state();
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    pub(crate) fn apply_host_bridge_event_to_app(
        host_label: &str,
        conn_gen: u64,
        event: UiBridgeEvent,
        runtime: &Arc<tokio::runtime::Runtime>,
        cx: &mut App,
    ) -> bool {
        if !cx.has_global::<SharedAppStore>() {
            return false;
        }
        {
            let store = cx.global::<SharedAppStore>();
            if store.window_count == 0
                || store
                    .host_connections
                    .get(host_label)
                    .is_none_or(|h| h.connection_gen != conn_gen || h.manually_disconnected)
            {
                return false;
            }
        }

        match event {
            UiBridgeEvent::Connected { req_tx, .. } => {
                let store = cx.global_mut::<SharedAppStore>();
                store
                    .repo_favicon_requests
                    .retain(|_, request| request.host != host_label);
                store.usage_limits.forget_host(host_label);
                store.system_notifications.forget_hydration(host_label);
                let entry = store.host_connections.get_mut(host_label).unwrap();
                entry.daemon_tx = Some(req_tx);
                entry.connected = true;
                entry.reconnect_attempt = 0;
                entry.status = format!("Connected: {host_label}");
                store.refresh_connection_summary();
                store.bump_revision();
            }
            UiBridgeEvent::Disconnected(reason) => {
                crate::crash_capture::disconnected(host_label);
                let store = cx.global_mut::<SharedAppStore>();
                store.system_notifications.forget_hydration(host_label);
                if let Ok(mut shared) = store.shared_chat_outbox.lock() {
                    shared.outbox.clear_dispatch_for_host(host_label);
                }
                store.clear_host_permissions(host_label);
                let was_connected = store.host_connections[host_label].connected;
                if was_connected {
                    store.clear_host_rooms(host_label);
                }
                store
                    .repo_favicon_requests
                    .retain(|_, request| request.host != host_label);
                let entry = store.host_connections.get_mut(host_label).unwrap();
                if !entry.connected && entry.shutdown_tx.is_none() {
                    return false;
                }
                entry.daemon_tx = None;
                entry.shutdown_tx = None;
                entry.connected = false;
                entry.status = reason;
                if was_connected {
                    entry.sessions.clear();
                }
                let is_server = matches!(entry.target, DaemonTarget::RemoteSsh { .. });
                if entry.is_bridge() && !store.bridge_announced(host_label) {
                    // The laptop is asleep or shut down. Its next announcement connects again.
                    store.remove_bridge_host(host_label);
                    return false;
                }
                let entry = store.host_connections.get_mut(host_label).unwrap();
                let delay = [5, 10, 30, 60][(entry.reconnect_attempt as usize).min(3)];
                entry.reconnect_attempt = entry.reconnect_attempt.saturating_add(1);
                let target = entry.target.clone();
                store.rebuild_merged_sessions();
                store.refresh_connection_summary();
                store.bump_revision();
                let host = host_label.to_string();
                let rt_timer = runtime.clone();
                let rt_connect = runtime.clone();
                cx.spawn(async move |cx| {
                    let _ = rt_timer
                        .spawn(async move {
                            tokio::time::sleep(Duration::from_secs(delay)).await;
                        })
                        .await;
                    cx.update(|cx| {
                        let store = cx.global::<SharedAppStore>();
                        if store.window_count > 0
                            && store.host_connections.get(&host).is_some_and(|h| {
                                h.connection_gen == conn_gen
                                    && !h.manually_disconnected
                                    && !h.connected
                                    && (!h.is_bridge() || store.bridge_announced(&host))
                            })
                        {
                            Self::connect_host_on_app(rt_connect, host, target, false, cx);
                        }
                    });
                })
                .detach();
                if is_server {
                    cx.global_mut::<SharedAppStore>()
                        .vps_bridge_machines
                        .remove(host_label);
                    Self::sync_bridged_laptops(runtime, cx);
                }
            }
            UiBridgeEvent::Server(server_ev) => {
                if matches!(server_ev, ServerEvent::Pong { .. }) {
                    return true;
                }
                if let Ok(mut shared) = cx.global::<SharedAppStore>().shared_chat_outbox.lock() {
                    shared.outbox.observe_server_event(host_label, &server_ev);
                }
                cx.global_mut::<SharedAppStore>()
                    .apply_permission_event(host_label, &server_ev);
                cx.global_mut::<SharedAppStore>().apply_room_event(host_label, &server_ev);
                match &server_ev {
                    ServerEvent::RepoFavicon {
                        cwd,
                        hash: Some(hash),
                        ext: Some(ext),
                        data_base64: Some(data),
                    } => {
                        let store = cx.global_mut::<SharedAppStore>();
                        if let Some(request) = store.repo_favicon_requests.get_mut(hash)
                            && request.host == host_label
                            && request.cwd == *cwd
                            && !request.importing
                        {
                            request.importing = true;
                            let dir = request.dir.clone();
                            let hash = hash.clone();
                            let completed_hash = hash.clone();
                            let ext = ext.clone();
                            let data = data.clone();
                            let import = cx.background_executor().spawn(async move {
                                multibot_core::favicons::import_repo_favicon_to_dir(
                                    &hash, &ext, &data, &dir,
                                )
                            });
                            cx.spawn(async move |cx| {
                                if import.await.is_ok() {
                                    cx.update(|cx| {
                                        if cx.has_global::<SharedAppStore>() {
                                            let store = cx.global_mut::<SharedAppStore>();
                                            store.repo_favicon_requests.remove(&completed_hash);
                                            store.bump_revision();
                                        }
                                    });
                                }
                            })
                            .detach();
                        }
                    }
                    ServerEvent::Harnesses { cli_versions, .. } if !cli_versions.is_empty() => {
                        cx.global_mut::<SharedAppStore>()
                            .host_cli_versions
                            .insert(host_label.to_string(), cli_versions.clone());
                    }
                    ServerEvent::UsageLimits { snapshots, .. } => {
                        cx.global_mut::<SharedAppStore>()
                            .usage_limits
                            .set_host(host_label, snapshots.clone());
                    }
                    ServerEvent::CrashRecorded { report_id } => {
                        crate::crash_capture::recorded(host_label, report_id);
                    }
                    ServerEvent::BridgeMachines { machines } => {
                        let store = cx.global_mut::<SharedAppStore>();
                        store
                            .vps_bridge_machines
                            .insert(host_label.to_string(), machines.clone());
                        store.bridge_runtime = Some(runtime.clone());
                        Self::sync_bridged_laptops(runtime, cx);
                    }

                    ServerEvent::HelloAck {
                        hostname,
                        daemon_version,
                        binary_hash,
                        ..
                    } => {
                        let entry = &cx.global::<SharedAppStore>().host_connections[host_label];
                        let is_bridge = entry.is_bridge();
                        let daemon_tx = entry.daemon_tx.clone();
                        if let Some(tx) = &daemon_tx {
                            crate::crash_capture::upload_pending(host_label, tx);
                            // Pre-load this host's live model catalog before the composer opens.
                            let _ = tx.send(ClientRequest::ListHarnesses);
                            if daemon_version.as_str() == multibot_proto::build_version() {
                                let _ = tx.send(ClientRequest::SetAgentUsageLimitsVisible {
                                    enabled: cx
                                        .global::<SharedAppStore>()
                                        .settings
                                        .allow_agent_usage_limits,
                                });
                            }
                            // A daemon from another build cannot decode this operation and is about
                            // to be replaced anyway, so the next connection shares the hosts.
                            if !is_bridge
                                && daemon_version.as_str() == multibot_proto::build_version()
                                && let Some(request) = build_sync_peers_request(
                                    host_label,
                                    &cx.global::<SharedAppStore>().settings.ssh_hosts,
                                )
                            {
                                let _ = tx.send(request);
                            }
                        }
                        let expected_ver = multibot_proto::build_version();
                        let upgrade_job = {
                            let store = cx.global_mut::<SharedAppStore>();
                            let entry = store.host_connections.get_mut(host_label).unwrap();
                            entry.reconnect_attempt = 0;
                            entry.daemon_version = Some(daemon_version.clone());
                            entry.daemon_binary_hash = Some(binary_hash.clone());
                            entry.status = format!("{hostname} · multibotd v{daemon_version}");

                            let bundled_path = match &entry.target {
                                DaemonTarget::RemoteSsh {
                                    bundled_linux_binary,
                                    ..
                                } => bundled_linux_binary.clone(),
                                _ => None,
                            };
                            let expected_hash = bundled_path
                                .as_deref()
                                .and_then(|p| {
                                    multibot_core::daemon_deploy::sha256_file_prefix_12(p).ok()
                                })
                                .unwrap_or_default();

                            let mut job = None;
                            if !is_bridge
                                && multibot_core::daemon_deploy::needs_remote_upgrade(
                                    daemon_version,
                                    binary_hash,
                                    expected_ver,
                                    &expected_hash,
                                )
                            {
                                if entry.daemon_upgrade_staged {
                                    store.daemon_notice = Some(format!(
                                        "{host_label} daemon v{daemon_version} will finish switching to v{expected_ver} when active chats go idle."
                                    ));
                                    store.daemon_notice_seq =
                                        store.daemon_notice_seq.wrapping_add(1);
                                } else if !entry.daemon_upgrade_attempted
                                    && let Some(DaemonTarget::RemoteSsh {
                                        host,
                                        bundled_linux_binary: Some(local_bin),
                                    }) = Some(entry.target.clone())
                                {
                                    entry.daemon_upgrade_attempted = true;
                                    store.daemon_notice = Some(format!(
                                        "Upgrading remote multibotd to v{expected_ver}..."
                                    ));
                                    store.daemon_notice_seq =
                                        store.daemon_notice_seq.wrapping_add(1);
                                    let host_label = host_label.to_string();
                                    let expected_target = Some(entry.target.clone());
                                    job = Some((host, local_bin, host_label, expected_target));
                                } else {
                                    store.daemon_notice = Some(format!(
                                        "Remote multibotd v{daemon_version} differs from desktop v{expected_ver}."
                                    ));
                                    store.daemon_notice_seq =
                                        store.daemon_notice_seq.wrapping_add(1);
                                }
                                store.daemon_upgrade_notice = store
                                    .daemon_notice
                                    .clone()
                                    .map(|notice| (host_label.to_string(), notice));
                            } else {
                                entry.daemon_upgrade_staged = false;
                                if store.daemon_upgrade_notice.as_ref().is_some_and(
                                    |(host, notice)| {
                                        host == host_label
                                            && store.daemon_notice.as_ref() == Some(notice)
                                    },
                                ) {
                                    store.daemon_notice = None;
                                    store.daemon_upgrade_notice = None;
                                    store.daemon_notice_seq =
                                        store.daemon_notice_seq.wrapping_add(1);
                                }
                            }
                            store.bump_revision();
                            job
                        };

                        if let Some((host, local_bin, host_label, expected_target)) = upgrade_job {
                            let rt_deploy = runtime.clone();
                            let rt_reconnect = runtime.clone();
                            let host_c = host.clone();
                            let bin_c = local_bin.clone();
                            cx.spawn(async move |cx| {
                                let res = rt_deploy
                                    .spawn(async move {
                                        multibot_core::daemon_deploy::ensure_remote_daemon_deployed(
                                            &host_c, &bin_c,
                                        )
                                        .await
                                    })
                                    .await;
                                cx.update(|cx| {
                                    if !cx.has_global::<SharedAppStore>() {
                                        return;
                                    }
                                    {
                                        let store = cx.global::<SharedAppStore>();
                                        if store.window_count == 0
                                            || store.host_connections.get(&host_label).is_none_or(
                                                |h| {
                                                    h.connection_gen != conn_gen
                                                        || h.manually_disconnected
                                                        || Some(h.target.clone()) != expected_target
                                                },
                                            )
                                        {
                                            return;
                                        }
                                    }
                                    match res {
                                        Ok(Ok(_)) => {
                                            cx.global_mut::<SharedAppStore>()
                                                .host_connections
                                                .get_mut(&host_label)
                                                .unwrap()
                                                .daemon_upgrade_staged = true;
                                            Self::connect_to_target_on_app(
                                                rt_reconnect,
                                                host_label,
                                                DaemonTarget::RemoteSsh {
                                                    host,
                                                    bundled_linux_binary: Some(local_bin),
                                                },
                                                false,
                                                cx,
                                            );
                                        }
                                        Ok(Err(err)) => {
                                            let store = cx.global_mut::<SharedAppStore>();
                                            store.daemon_notice = Some(format!(
                                                "Remote multibotd upgrade failed: {err}"
                                            ));
                                            store.daemon_notice_seq =
                                                store.daemon_notice_seq.wrapping_add(1);
                                            store.bump_revision();
                                        }
                                        Err(err) => {
                                            let store = cx.global_mut::<SharedAppStore>();
                                            store.daemon_notice = Some(format!(
                                                "Remote multibotd upgrade failed: {err}"
                                            ));
                                            store.daemon_notice_seq =
                                                store.daemon_notice_seq.wrapping_add(1);
                                            store.bump_revision();
                                        }
                                    }
                                });
                            })
                            .detach();
                        }
                    }
                    ServerEvent::Sessions { sessions } => {
                        let store = cx.global_mut::<SharedAppStore>();
                        store.host_connections.get_mut(host_label).unwrap().sessions =
                            sessions.clone();
                        let tx = store
                            .host_connections
                            .get(host_label)
                            .and_then(|h| h.daemon_tx.clone());
                        for session in
                            &mut store.host_connections.get_mut(host_label).unwrap().sessions
                        {
                            let key = canonical_session_key(host_label, session.agent, &session.id);
                            if store
                                .workspace_store
                                .auto_unarchive_waiting_if_active(&key, session)
                                && session.archived
                                && let Some(tx) = &tx
                                && tx
                                    .send(ClientRequest::UnarchiveSession {
                                        session_id: session.id.clone(),
                                    })
                                    .is_ok()
                            {
                                session.archived = false;
                            }
                        }
                        store.rebuild_merged_sessions();
                        store.workspace_store.reconcile_live_sessions(
                            store
                                .host_sessions
                                .iter()
                                .map(|(host, summary)| (host.as_str(), summary)),
                        );
                        store
                            .workspace_store
                            .seed_host_history_read(host_label, sessions);
                        store.reconcile_room_workspaces();
                        if store.persist_to_disk {
                            let _ = crate::workspace_persistence::save(&store.workspace_store);
                        }
                        store.bump_revision();
                    }
                    ServerEvent::SessionUpdated { session } => {
                        let store = cx.global_mut::<SharedAppStore>();
                        if let Some(existing) = store
                            .host_connections
                            .get_mut(host_label)
                            .unwrap()
                            .sessions
                            .iter_mut()
                            .find(|s| s.id == session.id && s.agent == session.agent)
                        {
                            *existing = session.clone();
                        } else {
                            store
                                .host_connections
                                .get_mut(host_label)
                                .unwrap()
                                .sessions
                                .insert(0, session.clone());
                        }
                        let key = canonical_session_key(host_label, session.agent, &session.id);
                        // Telemetry ticks rarely touch workspace state; skip the disk write
                        // unless this session's meta or waiting entry actually changed.
                        let workspace_before = session_workspace_state(&store.workspace_store, &key);
                        let woke = store
                            .workspace_store
                            .auto_unarchive_waiting_if_active(&key, session);
                        if woke
                            && session.archived
                            && let Some(tx) = store
                                .host_connections
                                .get(host_label)
                                .and_then(|h| h.daemon_tx.as_ref())
                                .or(store.daemon_tx.as_ref())
                        {
                            let _ = tx.send(ClientRequest::UnarchiveSession {
                                session_id: session.id.clone(),
                            });
                        }
                        let rerouted = store
                            .workspace_store
                            .reconcile_session(host_label, session)
                            > 0;
                        if rerouted {
                            store.reconcile_room_workspaces();
                        }
                        let workspace_changed = woke
                            || rerouted
                            || session_workspace_state(&store.workspace_store, &key)
                                != workspace_before;
                        if store.persist_to_disk && workspace_changed {
                            let _ = crate::workspace_persistence::save(&store.workspace_store);
                        }
                        store.bump_revision();
                    }
                    ServerEvent::HarnessSwitched { previous, session } => {
                        cx.global_mut::<SharedAppStore>()
                            .apply_harness_switch(host_label, previous, session);
                    }
                    ServerEvent::SessionForked { source_id, session } => {
                        cx.global_mut::<SharedAppStore>()
                            .apply_session_forked(host_label, source_id, session);
                    }
                    ServerEvent::SessionSpawned { session } => {
                        let store = cx.global_mut::<SharedAppStore>();
                        if let Some(existing) = store
                            .host_connections
                            .get_mut(host_label)
                            .unwrap()
                            .sessions
                            .iter_mut()
                            .find(|s| s.id == session.id && s.agent == session.agent)
                        {
                            *existing = session.clone();
                        } else {
                            store
                                .host_connections
                                .get_mut(host_label)
                                .unwrap()
                                .sessions
                                .insert(0, session.clone());
                        }
                        let moved = store
                            .workspace_store
                            .reconcile_session(host_label, session);
                        if moved > 0 {
                            store.reconcile_room_workspaces();
                        }
                        if moved > 0 && store.persist_to_disk {
                            let _ = crate::workspace_persistence::save(&store.workspace_store);
                        }
                        store.daemon_notice = Some(format!(
                            "Started {} session: {}",
                            session.agent.label(),
                            session.title
                        ));
                        store.daemon_notice_seq = store.daemon_notice_seq.wrapping_add(1);
                        store.bump_revision();
                    }
                    ServerEvent::SessionArchived {
                        session_id,
                        archived,
                    } => {
                        let store = cx.global_mut::<SharedAppStore>();
                        for s in &mut store.host_connections.get_mut(host_label).unwrap().sessions {
                            if s.id == *session_id {
                                s.archived = *archived;
                                s.archive_kill_process = *archived;
                            }
                        }
                        store.bump_revision();
                    }
                    ServerEvent::SessionInterrupted {
                        session_id,
                        ok,
                        detail,
                    } => {
                        let store = cx.global_mut::<SharedAppStore>();
                        if *ok {
                            for s in
                                &mut store.host_connections.get_mut(host_label).unwrap().sessions
                            {
                                if s.id == *session_id {
                                    s.working = false;
                                }
                            }
                        }
                        if *ok
                            || !matches!(
                                detail.as_str(),
                                "no active hosted process for session" | "process already exited"
                            )
                        {
                            store.daemon_notice = Some(if detail.is_empty() {
                                format!("Could not interrupt {session_id}.")
                            } else {
                                detail.clone()
                            });
                            store.daemon_notice_seq = store.daemon_notice_seq.wrapping_add(1);
                        }
                        store.bump_revision();
                    }
                    ServerEvent::HistoryAppend {
                        session_id,
                        messages,
                        working,
                        ..
                    } => {
                        let mut sessions_changed = false;
                        let store = cx.global_mut::<SharedAppStore>();
                        if let Some(is_working) = working {
                            for s in
                                &mut store.host_connections.get_mut(host_label).unwrap().sessions
                            {
                                if s.id == *session_id && s.working != *is_working {
                                    s.working = *is_working;
                                    sessions_changed = true;
                                }
                            }
                        }
                        if let Some(last_asst) = messages
                            .iter()
                            .rev()
                            .find(|m| m.role == MessageRole::Assistant)
                        {
                            let preview: String = last_asst.text.trim().chars().take(120).collect();
                            for s in
                                &mut store.host_connections.get_mut(host_label).unwrap().sessions
                            {
                                if s.id == *session_id {
                                    s.last_assistant_id = Some(last_asst.id.clone());
                                    if !preview.is_empty() {
                                        s.last_assistant_preview = Some(preview.clone());
                                    }
                                    if let Some(ts) = last_asst.timestamp_ms {
                                        s.last_assistant_ms = Some(ts);
                                        s.updated_at_ms = s.updated_at_ms.max(ts);
                                    }
                                    sessions_changed = true;
                                }
                            }
                        }
                        if sessions_changed {
                            store.bump_revision();
                        }
                    }
                    _ => {}
                }

                {
                    let store = cx.global_mut::<SharedAppStore>();
                    store.rebuild_merged_sessions();
                    store.refresh_connection_summary();
                    if matches!(
                        server_ev,
                        ServerEvent::Sessions { .. }
                            | ServerEvent::Rooms { .. }
                            | ServerEvent::SessionUpdated { .. }
                            | ServerEvent::SessionSpawned { .. }
                            | ServerEvent::SessionForked { .. }
                            | ServerEvent::SessionArchived { .. }
                            | ServerEvent::HarnessSwitched { .. }
                            | ServerEvent::RoomCreated { .. }
                            | ServerEvent::RoomUpdated { .. }
                            | ServerEvent::RoomDeleted { .. }
                    ) {
                        store.save_startup_snapshot();
                    }
                }

                crate::system_notifications::observe_server_event(host_label, &server_ev, cx);

                // Match & consume App-scoped `pending_older_page_before` for `ServerEvent::History`
                // (pruning stale entries where the file truncated past `req_before`) so ALL sibling
                // windows receive an exact `is_older_page_hint` without misclassifying partial
                // trailing `.jsonl` lines.
                let is_older_page_hint =
                    Self::consume_host_older_page_hint(cx, host_label, &server_ev);

                // Broadcast uniformly to ALL open windows (origin_id = 0 != any view_id >= 1).
                let tx = &cx.global::<SharedAppStore>().daemon_event_tx;
                if tx.receiver_count() > 0 {
                    let _ = tx.send(DaemonBroadcastEvent {
                        origin_view_id: 0,
                        host_label: host_label.to_string(),
                        is_older_page_hint,
                        event: server_ev,
                    });
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, hostname: &str, port: u16) -> multibot_core::SshHostConfig {
        multibot_core::SshHostConfig {
            name: name.into(),
            hostname: hostname.into(),
            user: "dev".into(),
            port,
            identity_file: None,
        }
    }

    fn peer(name: &str, hostname: &str, port: u16) -> multibot_proto::PeerHost {
        multibot_proto::PeerHost {
            name: name.into(),
            hostname: hostname.into(),
            user: "dev".into(),
            port,
            identity_file: None,
        }
    }

    #[test]
    fn peer_sync_leaves_out_the_connected_host_and_repeats_of_its_endpoint() {
        let hosts = vec![
            host("VPS Contabo", "contabo.example", 22),
            host("VPS Hetzner", "hetzner.example", 22),
            host("Hetzner again", "HETZNER.example", 22),
            host("Inne CRO", "cro.example", 2222),
        ];
        assert_eq!(
            build_sync_peers_request("VPS Hetzner", &hosts),
            Some(ClientRequest::SyncPeers {
                self_name: "VPS Hetzner".into(),
                peers: vec![
                    peer("VPS Contabo", "contabo.example", 22),
                    peer("Inne CRO", "cro.example", 2222),
                ],
            })
        );
    }

    #[test]
    fn peer_sync_matches_the_host_by_hostname_and_stays_silent_off_the_host_list() {
        let hosts = vec![
            host("VPS Contabo", "contabo.example", 22),
            host("VPS Hetzner", "hetzner.example", 22),
            host("VPS Hetzner alt", "hetzner.example", 2222),
        ];
        assert_eq!(
            build_sync_peers_request("CONTABO.example", &hosts),
            Some(ClientRequest::SyncPeers {
                self_name: "VPS Contabo".into(),
                peers: vec![
                    peer("VPS Hetzner", "hetzner.example", 22),
                    peer("VPS Hetzner alt", "hetzner.example", 2222),
                ],
            })
        );
        assert_eq!(build_sync_peers_request("unknown", &hosts), None);
    }

    #[test]
    fn peer_sync_tells_the_local_daemon_about_every_host_and_its_key() {
        let mut hosts = vec![
            host("VPS Contabo", "contabo.example", 22),
            host("VPS Hetzner", "hetzner.example", 22),
            host("Hetzner again", "HETZNER.example", 22),
        ];
        hosts[0].identity_file = Some(" C:/Users/dev/key ".into());
        hosts[1].identity_file = Some(" ".into());
        assert_eq!(
            build_sync_peers_request("localhost", &hosts),
            Some(ClientRequest::SyncPeers {
                self_name: multibot_proto::local_machine_name(),
                peers: vec![
                    multibot_proto::PeerHost {
                        identity_file: Some("C:/Users/dev/key".into()),
                        ..peer("VPS Contabo", "contabo.example", 22)
                    },
                    peer("VPS Hetzner", "hetzner.example", 22),
                ],
            })
        );
        // Another server cannot use a key that lies on this computer.
        assert_eq!(
            build_sync_peers_request("VPS Hetzner", &hosts),
            Some(ClientRequest::SyncPeers {
                self_name: "VPS Hetzner".into(),
                peers: vec![peer("VPS Contabo", "contabo.example", 22)],
            })
        );
        assert_eq!(build_sync_peers_request("localhost", &[]), None);
    }
}
