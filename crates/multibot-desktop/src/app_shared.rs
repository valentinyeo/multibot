use super::*;

/// Legacy ZigShell backfill only runs for a truly fresh install. A signed-in account or an
/// existing cloud sync baseline means another machine already owns workspace identity, so
/// re-importing legacy names would mint fresh ids and resurrect deleted workspaces.
pub(super) fn should_backfill_zigshel_workspaces(
    account_session_exists: bool,
    sync_baseline_exists: bool,
) -> bool {
    !account_session_exists && !sync_baseline_exists
}

pub(super) fn backfill_zigshel_workspaces(
    store: &mut WorkspaceStore,
    dir: &std::path::Path,
) -> bool {
    if !dir.exists() {
        return false;
    }
    let mut bundle = import_zigshel_bundle_readonly(Some(dir));
    if store
        .session_meta
        .values()
        .any(|m| m.workspace_id.is_some())
    {
        // An existing install already imported its legacy workspaces, so a deleted one must stay
        // deleted. Keep only the ones the user still has (the same id/name lookup
        // `merge_zigshel_bundle` uses) so shell backfills still remap and the one-time browser
        // opt-in still applies.
        bundle.workspaces.retain(|ws| {
            store.workspaces.iter().any(|existing| {
                existing.id.eq_ignore_ascii_case(&ws.id)
                    || existing.name.eq_ignore_ascii_case(&ws.name)
            })
        });
        // Existing installs already imported chats, but older builds misclassified tmux tabs.
        let is_shell = |key: &str| {
            multibot_core::workspaces::parse_session_key(key)
                .is_some_and(|(_, agent, _)| agent == "shell")
        };
        bundle.sessions.retain(|s| {
            is_shell(&s.session_key) && !store.session_titles.contains_key(&s.session_key)
        });
        bundle.favorites.retain(|s| {
            bundle
                .sessions
                .iter()
                .any(|session| session.session_key == s.session_key)
        });
        let has_browser_opt_ins = bundle.own_browser_profile_contents.is_some()
            || bundle.workspaces.iter().any(|ws| ws.own_browser_profile);
        if bundle.sessions.is_empty() && !has_browser_opt_ins {
            return false;
        }
    }
    let stats = merge_zigshel_bundle(store, &bundle);
    stats.sessions_assigned > 0
        || stats.favorites_added > 0
        || stats.workspaces_added > 0
        || stats.browser_profiles_enabled > 0
}

impl MultibotView {
    /// Enables disk persistence for Tier-2 chat cache and offline outbox (production `main.rs`).
    /// Loads the shared App-scoped `ChatOutbox` from disk ONCE so `Ctrl+N` sibling windows share
    /// the same queue without reloading or double-flushing entries on `HelloAck`.
    pub(crate) fn enable_disk_persistence(&mut self) {
        self.history.chat_cache.dir = Some(MultibotSettings::chat_cache_dir());
        self.outbox.persist_outbox_to_disk = true;
        if let Ok(mut shared) = self.outbox.shared_chat_outbox.lock() {
            if !shared.loaded_from_disk {
                let disk_outbox = ChatOutbox::load();
                for entry in disk_outbox.entries {
                    let _ = shared.outbox.enqueue_entry(entry);
                }
                shared.loaded_from_disk = true;
            }
            shared.persist_to_disk = true;
            self.outbox.chat_outbox = shared.outbox.clone();
        }
    }

    /// True only when disk persistence is explicitly enabled (production builds), ensuring unit
    /// tests never touch real `~/.config/Multibot/settings.json`.
    pub(crate) fn is_disk_persistence_enabled(&self, cx: &App) -> bool {
        self.sidebar_state.persist_to_disk
            || cx
                .try_global::<SharedAppStore>()
                .is_some_and(|s| s.persist_to_disk)
    }

    // =========================================================================
    // Cross-Window SharedAppStore Synchronization
    // =========================================================================

    pub(crate) fn sync_settings_to_shared(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<SharedAppStore>() {
            let (rev, was_in_sync) = {
                let store = cx.global_mut::<SharedAppStore>();
                let was_in_sync = store.revision == self.sync.last_synced_revision;
                if !was_in_sync || self.settings.last_update_etag.is_none() {
                    self.settings.last_update_etag = store.settings.last_update_etag.clone();
                }
                let hosts_changed = store.settings.ssh_hosts != self.settings.ssh_hosts;
                store.settings = self.settings.clone();
                if hosts_changed {
                    store.share_peer_hosts();
                }
                (store.bump_revision(), was_in_sync)
            };
            if was_in_sync {
                self.sync.last_synced_revision = rev;
            } else {
                self.sync_from_shared_store(cx);
            }
        }
    }

    pub(crate) fn sync_sessions_to_shared(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<SharedAppStore>() {
            let (rev, was_in_sync) = {
                let store = cx.global_mut::<SharedAppStore>();
                let was_in_sync = store.revision == self.sync.last_synced_revision;
                if !store.host_connections.is_empty() && !self.connection.host_statuses.is_empty() {
                    for (host, entry) in &mut store.host_connections {
                        entry.sessions = self
                            .connection
                            .host_sessions
                            .iter()
                            .filter(|(h, _)| h == host)
                            .map(|(_, s)| {
                                let mut session = s.clone();
                                // Approval flags come from daemon events, not window snapshots.
                                if let Some(current) = entry.sessions.iter().find(|current| {
                                    current.id == session.id && current.agent == session.agent
                                }) {
                                    session.waiting_for_permission = current.waiting_for_permission;
                                    session.needs_attention |= current.waiting_for_permission;
                                }
                                session
                            })
                            .collect();
                    }
                    store.rebuild_merged_sessions();
                    store.refresh_connection_summary();
                    self.connection.sessions = store.sessions.clone();
                    self.connection.host_statuses = store.host_status_snapshots();
                    self.connection.connection_status = store.connection_status.clone();
                    (store.bump_revision(), was_in_sync)
                } else {
                    store.sessions = self.connection.sessions.clone();
                    store.connected_host = self.connection.connected_host.clone();
                    store.connection_status = self.connection.connection_status.clone();
                    store.daemon_tx = self.connection.daemon_tx.clone();
                    store.daemon_version = self.connection.daemon_version.clone();
                    store.daemon_binary_hash = self.connection.daemon_binary_hash.clone();
                    (store.bump_revision(), was_in_sync)
                }
            };
            if was_in_sync {
                self.sync.last_synced_revision = rev;
            } else {
                self.sync_from_shared_store(cx);
            }
        }
    }

    pub(crate) fn sync_workspace_to_shared(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<SharedAppStore>() {
            let (rev, was_in_sync) = {
                let store = cx.global_mut::<SharedAppStore>();
                let was_in_sync = store.revision == self.sync.last_synced_revision;
                store.workspace_store = self.sidebar_state.workspace_store.clone();
                store.palette_stats = self.palette_state.stats.clone();
                store.unread_only = self.sidebar_state.unread_only;
                (store.bump_revision(), was_in_sync)
            };
            if was_in_sync {
                self.sync.last_synced_revision = rev;
            } else {
                self.sync_from_shared_store(cx);
            }
            SharedAppStore::schedule_reminder_timer(cx);
        }
    }

    pub(crate) fn sync_update_state_to_shared(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<SharedAppStore>() {
            let (rev, was_in_sync) = {
                let store = cx.global_mut::<SharedAppStore>();
                let was_in_sync = store.revision == self.sync.last_synced_revision;
                store.update_state = self.update_ui.state.clone();
                store.update_last_release = self.update_ui.last_release.clone();
                store.update_in_flight = self.updater.update_in_flight;
                (store.bump_revision(), was_in_sync)
            };
            if was_in_sync {
                self.sync.last_synced_revision = rev;
            } else {
                self.sync_from_shared_store(cx);
            }
        }
    }

    pub(crate) fn sync_from_shared_store(&mut self, cx: &mut Context<Self>) {
        if !cx.has_global::<SharedAppStore>() {
            return;
        }
        let mut changed = false;
        let mut sidebar_changed = false;
        let mut ready_hosts = Vec::new();
        let next_open_browsers = cx
            .global::<SharedAppStore>()
            .merged_open_browser_sessions();
        if self.shared_open_browsers != next_open_browsers {
            self.shared_open_browsers = next_open_browsers;
            changed = true;
        }

        let (
            rev,
            settings_diff,
            next_settings,
            update_in_flight,
            update_action_tx,
            update_last_release,
            update_state,
        ) = {
            let store = cx.global::<SharedAppStore>();
            (
                store.revision,
                store.settings != self.settings,
                store.settings.clone(),
                store.update_in_flight,
                store.update_action_tx.clone(),
                store.update_last_release.clone(),
                store.update_state.clone(),
            )
        };

        self.updater.update_in_flight = update_in_flight;
        if !update_in_flight {
            self.update_ui.pending_action = None;
        }
        if update_action_tx.is_some() {
            self.updater.update_action_tx = update_action_tx;
        }

        if settings_diff {
            let mut next_settings = next_settings;
            if self.selection.selected_session.is_some() {
                next_settings.shell_fullscreen = self.settings.shell_fullscreen;
            }
            let visible_changed = !settings_visible_eq(&self.settings, &next_settings);
            let sections_changed = self.settings.show_sidebar_groups
                != next_settings.show_sidebar_groups
                || self.settings.all_sidebar_smart_sections_config()
                    != next_settings.all_sidebar_smart_sections_config();
            self.settings = next_settings;
            if sections_changed {
                self.sidebar_state.pinned_smart_section = None;
                self.reset_list_order(cx);
            }
            self.slash_picker_state.usage = self.settings.slash_command_usage.clone();
            #[cfg(any(windows, test))]
            if !self.browser.browser_split_dragging {
                self.browser.model.split_ratio = self
                    .settings
                    .browser_split_ratio
                    .map_or(multibot_core::browser_pane::DEFAULT_SPLIT_RATIO, |ratio| {
                        multibot_core::browser_pane::clamp_split_ratio(ratio, 0.0)
                    });
            }
            // A window that is mid-drag keeps its own width: another window's save must
            // never yank the divider out from under the pointer.
            if !self.computer_split.dragging {
                self.computer_split.ratio = self.settings.computer_split_ratio.map_or(
                    multibot_core::browser_pane::DEFAULT_SPLIT_RATIO,
                    |ratio| multibot_core::browser_pane::clamp_split_ratio(ratio, 0.0),
                );
            }
            if visible_changed {
                self.sidebar_state.set_mode(self.settings.sidebar_mode);
                self.cleanup_unmounted_surface_state();
                self.chat_state.font_size_pt = self
                    .settings
                    .chat_font_size_pt
                    .clamp(MIN_CHAT_FONT_SIZE_PT, MAX_CHAT_FONT_SIZE_PT);
                changed = true;
            }
        }

        // Always sync update_ui state/release from App-scoped SharedAppStore even when
        // store.revision did not bump (e.g. background UpdateAvailable while sidebar is
        // Collapsed/Hidden), while gating cx.notify() on actual visible UI impact so
        // Collapsed/Hidden sidebars incur ZERO idle redraws (Hard Invariant #4).
        if update_last_release.is_some() && self.update_ui.last_release != update_last_release {
            self.update_ui.last_release = update_last_release;
        }
        let was_card_visible = self.update_ui.is_card_visible(
            self.settings.sidebar_mode,
            self.sidebar_state.is_shown(),
            self.settings.dismissed_update_version.as_deref(),
        );
        let update_state_changed = self.update_ui.set_update_state(update_state);
        let now_card_visible = self.update_ui.is_card_visible(
            self.settings.sidebar_mode,
            self.sidebar_state.is_shown(),
            self.settings.dismissed_update_version.as_deref(),
        );
        if update_state_changed
            && (was_card_visible || now_card_visible || self.active_modal == ActiveModal::Palette)
        {
            changed = true;
        }

        if rev != self.sync.last_synced_revision {
            let store = cx.global::<SharedAppStore>();
            if self.chat_state.pending_permissions != store.pending_permissions {
                self.chat_state.pending_permissions = store.pending_permissions.clone();
                self.chat_state
                    .deny_note_inputs
                    .retain(|(key, request), _| {
                        store
                            .pending_permissions
                            .get(key)
                            .is_some_and(|prompts| prompts.iter().any(|p| p.request_id == *request))
                    });
                changed = true;
            }
            let (active_changed, background_changed) =
                self.session_list_changes(&store.host_sessions, &store.sessions);
            changed |=
                active_changed || self.connection.host_statuses != store.host_status_snapshots();
            sidebar_changed |= background_changed;
            ready_hosts = store
                .host_connections
                .iter()
                .filter(|(host, entry)| {
                    entry.daemon_tx.is_some()
                        && self
                            .connection
                            .host_txs
                            .get(*host)
                            .is_none_or(|tx| tx.is_closed())
                })
                .map(|(host, _)| host.clone())
                .collect();
            self.connection.host_txs = store
                .host_connections
                .iter()
                .filter_map(|(host, entry)| entry.daemon_tx.clone().map(|tx| (host.clone(), tx)))
                .collect();
            let (
                sessions,
                workspace_store,
                palette_stats,
                unread_only,
                connected_host,
                connection_status,
                daemon_tx,
                connection_gen,
                daemon_version,
                daemon_binary_hash,
                daemon_notice,
                daemon_notice_seq,
                update_notice,
                update_notice_seq,
            ) = {
                let store = cx.global::<SharedAppStore>();
                (
                    store.sessions.clone(),
                    store.workspace_store.clone(),
                    store.palette_stats.clone(),
                    store.unread_only,
                    store.connected_host.clone(),
                    store.connection_status.clone(),
                    store.daemon_tx.clone(),
                    store.connection_gen,
                    store.daemon_version.clone(),
                    store.daemon_binary_hash.clone(),
                    store.daemon_notice.clone(),
                    store.daemon_notice_seq,
                    store.update_notice.clone(),
                    store.update_notice_seq,
                )
            };

            if connection_gen != self.sync.last_synced_connection_gen
                && cx.global::<SharedAppStore>().host_connections.is_empty()
            {
                self.clear_active_session_view(cx);
                self.history.pending_switch_tokens.clear();
                self.history.pending_older_page_before.clear();
                self.selection.pending_spawn_open = false;
                self.notice = None;
                changed = true;
            }
            let host_gens: HashMap<String, u64> = cx
                .global::<SharedAppStore>()
                .host_connections
                .iter()
                .map(|(host, entry)| (host.clone(), entry.connection_gen))
                .collect();
            let reconnected_hosts: HashSet<&str> = host_gens
                .iter()
                .filter(|(host, generation)| {
                    self.sync
                        .last_synced_host_gens
                        .get(*host)
                        .is_some_and(|previous| *previous != 0 && **generation > *previous)
                })
                .map(|(host, _)| host.as_str())
                // A laptop that left has no entry to compare when it returns, so reset it now.
                .chain(
                    self.sync
                        .last_synced_host_gens
                        .keys()
                        .filter(|host| !host_gens.contains_key(*host))
                        .map(String::as_str),
                )
                .collect();
            if !reconnected_hosts.is_empty() {
                let mut stale_session_ids: HashSet<String> = self
                    .history
                    .pending_switch_tokens
                    .iter()
                    .filter(|(_, token)| reconnected_hosts.contains(token.key.host.as_str()))
                    .map(|(id, _)| id.clone())
                    .collect();
                stale_session_ids.extend(
                    self.connection
                        .host_sessions
                        .iter()
                        .filter(|(host, _)| reconnected_hosts.contains(host.as_str()))
                        .map(|(_, session)| session.id.clone()),
                );
                if reconnected_hosts.contains(self.active_session_host()) {
                    self.history.pending_switch_tokens.clear();
                    self.history.pending_older_page_before.clear();
                } else {
                    self.history
                        .pending_switch_tokens
                        .retain(|_, token| !reconnected_hosts.contains(token.key.host.as_str()));
                    self.history
                        .pending_older_page_before
                        .retain(|id, _| !stale_session_ids.contains(id));
                }
                if reconnected_hosts.contains(self.active_session_host()) {
                    self.selection.pending_spawn_open = false;
                    self.chat_state.pending_harness_switch = None;
                    self.notice = None;
                }
                changed = true;
            }
            self.list_order.hydrated_hosts.retain(|host| {
                !reconnected_hosts.contains(host.as_str())
                    && cx
                        .global::<SharedAppStore>()
                        .host_connections
                        .get(host)
                        .is_some_and(|entry| entry.connected)
            });
            self.sync.last_synced_host_gens = host_gens;
            self.sync.last_synced_connection_gen = connection_gen;
            let store = cx.global::<SharedAppStore>();
            self.connection.host_sessions = store.host_sessions.clone();
            self.connection.host_statuses = store.host_status_snapshots();
            if self.connection.sessions != sessions {
                self.connection.sessions = sessions;
                if let Some(ref sel) = self.selection.selected_session.clone()
                    && let Some((_, fresh)) = self.host_for_session_key(&canonical_session_key(
                        self.active_session_host(),
                        sel.agent,
                        &sel.id,
                    ))
                {
                    self.selection.selected_session = Some(fresh);
                }
            }
            if workspace_store.session_meta.iter().any(|(key, meta)| {
                meta.last_input_ms
                    != self
                        .sidebar_state
                        .workspace_store
                        .session_meta
                        .get(key)
                        .and_then(|old| old.last_input_ms)
            }) {
                self.reset_list_order(cx);
            }
            if self.sidebar_state.workspace_store != workspace_store {
                self.sidebar_state.recents_collapsed = workspace_store.recents_section_collapsed;
                self.sidebar_state.workspace_store = workspace_store;
                // Sync may consolidate away the workspace this window is showing.
                let active_workspace = self.sidebar_state.active_workspace_id.clone();
                let active_is_view = matches!(
                    active_workspace.as_str(),
                    multibot_core::workspaces::ALL_WORKSPACES_ID
                        | multibot_core::workspaces::STARRED_WORKSPACE_ID
                        | multibot_core::workspaces::DEFAULT_WORKSPACE_ID
                );
                if !active_is_view
                    && self
                        .sidebar_state
                        .workspace_store
                        .workspace_by_id(&active_workspace)
                        .is_none()
                {
                    self.sidebar_state.active_workspace_id =
                        multibot_core::workspaces::DEFAULT_WORKSPACE_ID.to_string();
                }
                self.refresh_favicon_paths(cx);
                if let Some(session) = &self.selection.selected_session {
                    let full_width = self
                        .sidebar_state
                        .workspace_store
                        .session_meta
                        .get(&self.session_key_for(session))
                        .is_some_and(|meta| meta.full_width);
                    if full_width != self.settings.shell_fullscreen {
                        self.apply_session_full_width(full_width);
                    }
                }
                changed = true;
            }
            if self.palette_state.stats != palette_stats {
                self.palette_state.stats = palette_stats;
                changed = true;
            }
            if self.sidebar_state.unread_only != unread_only {
                self.sidebar_state.unread_only = unread_only;
                changed = true;
            }
            if self.connection.connected_host != connected_host {
                self.connection.connected_host = connected_host;
                changed = true;
            }
            if self.connection.connection_status != connection_status {
                self.connection.connection_status = connection_status;
                changed = true;
            }
            if self.connection.daemon_tx.is_some() != daemon_tx.is_some() {
                self.connection.daemon_tx = daemon_tx;
                changed = true;
            } else if daemon_tx.is_some() {
                self.connection.daemon_tx = daemon_tx;
            }
            if self.connection.daemon_version != daemon_version {
                self.connection.daemon_version = daemon_version;
                changed = true;
            }
            if self.connection.daemon_binary_hash != daemon_binary_hash {
                self.connection.daemon_binary_hash = daemon_binary_hash;
                changed = true;
            }
            if daemon_notice_seq != self.sync.last_daemon_notice_seq {
                self.sync.last_daemon_notice_seq = daemon_notice_seq;
                if daemon_notice.is_some() || self.notice == self.sync.last_daemon_notice {
                    self.notice = daemon_notice.clone();
                    changed = true;
                }
                self.sync.last_daemon_notice = daemon_notice;
            }
            if update_notice_seq != self.updater.last_update_notice_seq {
                self.updater.last_update_notice_seq = update_notice_seq;
                if let Some(msg) = update_notice {
                    self.notice = Some(msg);
                    changed = true;
                }
            }

            changed |= self.refresh_favicon_paths(cx);
            changed |= self.sync_room_sidebar_items(cx);
            self.sync.last_synced_revision = rev;
        }

        if self.chat_state.pending_harness_switch.is_some()
            && self.active_session_tx().is_none_or(|tx| tx.is_closed())
        {
            self.chat_state.pending_harness_switch = None;
        }
        for host in ready_hosts {
            self.refresh_startup_selection(&host);
        }
        self.sync_busy_dots_timer(cx);
        if sidebar_changed {
            self.defer_list_resort(cx);
        }
        if changed {
            self.cleanup_unmounted_surface_state();
            self.chat_state.sidebar_notify_timer = None;
            cx.notify();
        } else if sidebar_changed {
            self.notify_sidebar_after_typing(cx);
        }
    }
}
