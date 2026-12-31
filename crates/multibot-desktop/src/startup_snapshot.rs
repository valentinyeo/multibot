use crate::app::MultibotView;
use crate::rooms::OpenRoom;
use crate::startup_snapshot_writer::StartupSnapshotWriter;
use crate::state::{HostConnectionState, MainSurface, SharedAppStore};
use gpui_kit::{App, Context};
use multibot_core::cache::ChatCache;
use multibot_core::startup_snapshot::{CachedHostSnapshot, StartupSnapshot};
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, FREQUENT_SPLIT_ID, PROACTIVE_WORKSPACE_ID, STARRED_WORKSPACE_ID,
    WorkspaceView, canonical_session_key, is_system_workspace_id, order_entry_sidebar_target,
};
use multibot_core::{DaemonTarget, MultibotSettings};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StartupViewTarget {
    pub surface: String,
    pub workspace_id: Option<String>,
    pub session_key: Option<String>,
    pub room: Option<OpenRoom>,
}

impl SharedAppStore {
    pub(crate) fn hydrate_startup_snapshot(&mut self, snapshot: StartupSnapshot) {
        for (label, mut cached) in snapshot.hosts {
            let target =
                if let Some(host) = self.settings.ssh_hosts.iter().find(|h| h.name == label) {
                    DaemonTarget::RemoteSsh {
                        host: host.clone(),
                        bundled_linux_binary: MultibotView::find_bundled_linux_daemon(),
                    }
                } else if label == "localhost" && self.settings.enable_local_host {
                    let Some(bin) = MultibotView::find_local_daemon() else {
                        continue;
                    };
                    DaemonTarget::local(bin, &self.settings)
                } else {
                    continue;
                };
            cached.clear_runtime_state();
            self.host_rooms.insert(label.clone(), cached.rooms);
            self.host_connections.insert(
                label.clone(),
                HostConnectionState {
                    host_label: label,
                    target,
                    status: "Offline".into(),
                    connected: false,
                    manually_disconnected: false,
                    reconnect_attempt: 0,
                    daemon_tx: None,
                    shutdown_tx: None,
                    connection_gen: 0,
                    daemon_version: None,
                    daemon_binary_hash: None,
                    daemon_upgrade_attempted: false,
                    daemon_upgrade_staged: false,
                    sessions: cached.sessions,
                },
            );
        }
        self.rebuild_merged_sessions();
        self.workspace_store.reconcile_live_sessions(
            self.host_sessions
                .iter()
                .map(|(host, session)| (host.as_str(), session)),
        );
        self.reconcile_room_workspaces();
        self.refresh_connection_summary();
        let target = StartupViewTarget {
            surface: snapshot.last_surface,
            workspace_id: snapshot.last_workspace_id,
            session_key: snapshot.last_session_key,
            room: snapshot
                .last_room_host
                .zip(snapshot.last_room_id)
                .map(|(host, room_id)| OpenRoom { host, room_id }),
        };
        self.last_startup_view = target.clone();
        self.startup_view_target = Some(target);
    }

    pub(crate) fn startup_snapshot(&self) -> StartupSnapshot {
        StartupSnapshot {
            hosts: self
                .host_connections
                .iter()
                .filter(|(_, h)| !h.manually_disconnected)
                .map(|(host, connection)| {
                    (
                        host.clone(),
                        CachedHostSnapshot {
                            sessions: connection.sessions.clone(),
                            rooms: self.host_rooms.get(host).cloned().unwrap_or_default(),
                        },
                    )
                })
                .collect(),
            last_surface: self.last_startup_view.surface.clone(),
            last_workspace_id: self.last_startup_view.workspace_id.clone(),
            last_session_key: self.last_startup_view.session_key.clone(),
            last_room_host: self.last_startup_view.room.as_ref().map(|r| r.host.clone()),
            last_room_id: self
                .last_startup_view
                .room
                .as_ref()
                .map(|r| r.room_id.clone()),
            ..Default::default()
        }
    }

    pub(crate) fn save_startup_snapshot(&mut self) {
        if !self.persist_to_disk {
            return;
        }
        if self.startup_snapshot_writer.is_none() {
            let path = self
                .startup_snapshot_path_override
                .clone()
                .unwrap_or_else(MultibotSettings::startup_snapshot_path);
            match StartupSnapshotWriter::new(path) {
                Ok(writer) => self.startup_snapshot_writer = Some(writer),
                Err(err) => {
                    eprintln!("Startup snapshot writer failed: {err:#}");
                    return;
                }
            }
        }
        self.startup_snapshot_writer
            .as_ref()
            .unwrap()
            .save(&self.startup_snapshot());
    }

    pub(crate) fn flush_startup_snapshot(&self) {
        if self.persist_to_disk
            && let Some(writer) = &self.startup_snapshot_writer
            && let Err(err) = writer.flush()
        {
            eprintln!("Startup snapshot save failed: {err:#}");
        }
    }
}

impl MultibotView {
    pub(crate) fn startup_view_target(&self) -> StartupViewTarget {
        StartupViewTarget {
            surface: if self.main_surface == MainSurface::Inbox {
                "inbox"
            } else {
                "chat"
            }
            .into(),
            workspace_id: Some(
                if self.sidebar_state.active_workspace_id == ALL_WORKSPACES_ID {
                    match self.sidebar_state.active_workspace_view {
                        WorkspaceView::Frequent => FREQUENT_SPLIT_ID.into(),
                        WorkspaceView::Favorites => STARRED_WORKSPACE_ID.into(),
                        WorkspaceView::Proactive => PROACTIVE_WORKSPACE_ID.into(),
                        WorkspaceView::All => ALL_WORKSPACES_ID.into(),
                    }
                } else {
                    self.sidebar_state.active_workspace_id.clone()
                },
            ),
            session_key: self
                .selection
                .selected_session
                .as_ref()
                .map(|s| self.session_key_for(s)),
            room: self.rooms.open.clone(),
        }
    }

    pub(crate) fn capture_startup_view(&self, cx: &mut App) {
        let target = self.startup_view_target();
        let store = cx.global_mut::<SharedAppStore>();
        if store.last_startup_view != target {
            store.last_startup_view = target;
            store.save_startup_snapshot();
        }
    }

    pub(crate) fn restore_startup_view(&mut self, cx: &mut Context<Self>) {
        let store = cx.global_mut::<SharedAppStore>();
        let cache_dir = store
            .startup_chat_cache_dir_override
            .clone()
            .or_else(|| store.persist_to_disk.then(MultibotSettings::chat_cache_dir));
        self.history.chat_cache = cache_dir.map(ChatCache::new).unwrap_or_default();
        let target = store.startup_view_target.take();
        self.sync_room_sidebar_items(cx);
        let Some(target) = target else {
            return;
        };
        if let Some(id) = target.workspace_id
            && (is_system_workspace_id(&id)
                || self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&id)
                    .is_some())
        {
            let (id, view) = order_entry_sidebar_target(&id);
            self.sidebar_state.active_workspace_id = id.into();
            self.sidebar_state.active_workspace_view = view;
        }
        if target.surface == "inbox" {
            self.set_main_surface(MainSurface::Inbox);
        } else if let Some(room) = target.room.filter(|open| {
            cx.global::<SharedAppStore>()
                .host_rooms
                .get(&open.host)
                .is_some_and(|rooms| rooms.iter().any(|room| room.id == open.room_id))
        }) {
            self.rooms.open = Some(room);
            self.sync_terminal_active_scope();
        } else if let Some(key) = target.session_key
            && let Some((host, session)) = self
                .connection
                .host_sessions
                .iter()
                .find(|(host, session)| {
                    canonical_session_key(host, session.agent, &session.id) == key
                })
                .cloned()
        {
            self.select_session_on_host(host, session, cx);
        }
    }

    pub(crate) fn refresh_startup_selection(&mut self, host: &str) {
        if let Some(room) = self.rooms.open.as_ref().filter(|r| r.host == host) {
            if let Some(tx) = self.tx_for_host(host) {
                let _ = tx.send(multibot_proto::ClientRequest::GetRoomHistory {
                    room_id: room.room_id.clone(),
                    limit: Some(200),
                });
            }
        } else if self.active_session_host() == host
            && let Some(session) = &self.selection.selected_session
            && let Some(tx) = self.active_session_tx()
        {
            let key = multibot_core::cache::CacheKey::new(host, session.agent, &session.id);
            let known_probe = self
                .history
                .chat_cache
                .get(&key)
                .and_then(|s| s.probe_sha256.clone());
            let _ = tx.send(multibot_proto::ClientRequest::WatchSession {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent: session.agent,
                // The `ReadHistory` right below sends the snapshot over the wire.
                skip_initial_history: true,
            });
            let _ = tx.send(multibot_proto::ClientRequest::ReadHistory {
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                agent: session.agent,
                tail: Some(200),
                before_offset: None,
                max_bytes: Some(multibot_core::cache::MAX_SESSION_CACHE_BYTES),
                known_probe,
            });
        }
    }
}
