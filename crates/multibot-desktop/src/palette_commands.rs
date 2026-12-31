use super::*;
use crate::chat_view::MessageMenuAction;
use multibot_core::workspaces::{ReorderDirection, SmartSection};

impl MultibotView {
    pub(super) fn start_agent_session(
        &mut self,
        agent: AgentKind,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let active = self.active_session_host().to_string();
        let mut hosts: Vec<String> = self
            .connection
            .host_txs
            .iter()
            .filter(|(_, tx)| !tx.is_closed())
            .map(|(host, _)| host.clone())
            .collect();
        hosts.sort_by_key(|host| host.to_lowercase());
        if let Some(pos) = hosts.iter().position(|host| *host == active) {
            let current = hosts.remove(pos);
            hosts.insert(0, current);
        }
        if hosts.len() <= 1 {
            let host = hosts.into_iter().next().unwrap_or(active);
            self.start_agent_session_on_host(host, agent, window, cx);
            return;
        }
        self.open_spawn_picker(
            PaletteMode::HostPicker(SessionHostPicker { agent, hosts }),
            "Choose server…",
            window,
            cx,
        );
    }

    fn start_agent_session_on_host(
        &mut self,
        host: String,
        agent: AgentKind,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let directories = self.sidebar_state.workspace_store.workspace_directories(
            &self.sidebar_state.active_workspace_id,
            &host,
            &self.session_inputs(),
        );
        if directories.len() <= 1 {
            self.close_palette();
            let cwd = directories
                .into_iter()
                .next()
                .unwrap_or_else(|| self.default_spawn_cwd_for_host(&host));
            self.spawn_new_session_on_host(&host, agent, cwd, None, None, cx);
            return;
        }
        self.open_spawn_picker(
            PaletteMode::DirectoryPicker(SessionDirectoryPicker {
                agent,
                host,
                directories,
            }),
            "Choose, create, or paste repo to clone…",
            window,
            cx,
        );
    }

    fn open_spawn_picker(
        &mut self,
        mode: PaletteMode,
        placeholder: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.active_modal = ActiveModal::Palette;
        self.palette_state.mode = mode;
        self.palette_state.selected_index = 0;
        self.palette_state.scroll_handle.scroll_to_item(0);
        if let Some(window) = window {
            self.inputs.palette_input.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn execute_palette_row(
        &mut self,
        row: PaletteRow,
        now_ms: i64,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.execute_palette_row_inner(row, now_ms, window.as_deref_mut(), cx);
        if let Some(win) = window {
            let palette_still_focused = self.active_modal != ActiveModal::Palette
                && self
                    .inputs
                    .palette_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(win);
            if palette_still_focused {
                self.focus_active_surface_default(win, cx);
            }
        }
    }

    pub(super) fn execute_palette_row_inner(
        &mut self,
        row: PaletteRow,
        now_ms: i64,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let PaletteRow::Command { id, .. } = &row {
            multibot_core::crash::record_breadcrumb(&format!(
                "palette:{}",
                id.split(':').next().unwrap_or("command")
            ));
        }
        let mode = self.palette_state.mode.clone();
        self.palette_state.reset();
        match mode {
            PaletteMode::PickWorkspaceForFavicon { clear } => {
                self.close_palette();
                if let PaletteRow::Workspace { workspace_id, .. } = row
                    && self
                        .sidebar_state
                        .workspace_store
                        .is_real_workspace_id(&workspace_id)
                {
                    if clear {
                        self.clear_workspace_favicon(&workspace_id, cx);
                    } else {
                        self.prompt_favicon_file(workspace_id, true, cx);
                    }
                }
                cx.notify();
                return;
            }
            PaletteMode::PickWorkspaceForFolders => {
                if let PaletteRow::Workspace { workspace_id, .. } = row
                    && self
                        .sidebar_state
                        .workspace_store
                        .is_real_workspace_id(&workspace_id)
                {
                    self.open_workspace_management_palette(
                        PaletteMode::ManageWorkspaceFolders { workspace_id },
                        window,
                        cx,
                    );
                }
                return;
            }
            PaletteMode::ManageWorkspaceFolders { workspace_id } => {
                if let PaletteRow::Command { id, .. } = row {
                    let result = if let Some(path) = id.strip_prefix("pal-ws-folder-add-custom:") {
                        self.sidebar_state.workspace_store.add_workspace_folder(
                            &workspace_id,
                            None,
                            path,
                        )
                    } else if let Some((host, path)) = id
                        .strip_prefix("pal-ws-folder-add-discovered:")
                        .and_then(|value| serde_json::from_str::<(String, String)>(value).ok())
                    {
                        self.sidebar_state.workspace_store.add_workspace_folder(
                            &workspace_id,
                            Some(host),
                            &path,
                        )
                    } else if let Some(folder) = id
                        .strip_prefix("pal-ws-folder-remove:")
                        .and_then(|index| index.parse::<usize>().ok())
                        .and_then(|index| {
                            self.sidebar_state
                                .workspace_store
                                .workspace_by_id(&workspace_id)?
                                .folders
                                .get(index)
                                .cloned()
                        })
                    {
                        Ok(self.sidebar_state.workspace_store.remove_workspace_folder(
                            &workspace_id,
                            folder.host.as_deref(),
                            &folder.path,
                        ))
                    } else {
                        Ok(false)
                    };
                    match result {
                        Ok(true) => self.workspace_folders_changed(cx),
                        Ok(false) => {}
                        Err(err) => self.notice = Some(format!("Could not attach folder: {err}")),
                    }
                }
                self.open_workspace_management_palette(
                    PaletteMode::ManageWorkspaceFolders { workspace_id },
                    window,
                    cx,
                );
                return;
            }
            PaletteMode::DraftProjectPicker { scope } => {
                let PaletteRow::Command { id, .. } = row else {
                    self.close_palette();
                    cx.notify();
                    return;
                };
                if id == launcher::DRAFT_GITHUB_EMPTY_ROW_ID {
                    self.palette_state.mode = PaletteMode::DraftProjectPicker { scope };
                    cx.notify();
                    return;
                }
                if let Some(slug) = id.strip_prefix("pal-draft-github-repo:") {
                    if let Some(entry) = self
                        .merged_github_repos()
                        .into_iter()
                        .find(|entry| entry.repo.name_with_owner.trim().eq_ignore_ascii_case(slug))
                    {
                        let return_query =
                            self.inputs.palette_input.read(cx).value().to_string();
                        self.palette_state.mode = PaletteMode::DraftCloneTarget {
                            repo: entry.repo,
                            return_scope: scope,
                            return_query,
                        };
                        self.palette_state.selected_index = 0;
                        self.palette_state.scroll_handle.scroll_to_item(0);
                        self.active_modal = ActiveModal::Palette;
                        if let Some(window) = window {
                            self.inputs.palette_input.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                                input.set_placeholder(
                                    launcher::DRAFT_CLONE_TARGET_PLACEHOLDER,
                                    window,
                                    cx,
                                );
                                input.focus(window, cx);
                            });
                        }
                    } else {
                        self.palette_state.mode = PaletteMode::DraftProjectPicker { scope };
                    }
                    cx.notify();
                    return;
                }
                self.close_palette();
                let chosen = if let Some((host, name)) = id
                    .strip_prefix("pal-draft-create-project:")
                    .and_then(|choice| serde_json::from_str::<(String, String)>(choice).ok())
                {
                    self.request_project_dir(host, name, None);
                    true
                } else if let Some((host, name, clone_url)) = id
                    .strip_prefix("pal-draft-clone-project:")
                    .and_then(|choice| {
                        serde_json::from_str::<(String, String, String)>(choice).ok()
                    })
                {
                    self.request_project_dir(host, name, Some(clone_url));
                    true
                } else if let Some((host, cwd)) =
                    id.strip_prefix("pal-draft-project:").and_then(|choice| {
                        serde_json::from_str::<(String, Option<String>)>(choice).ok()
                    })
                    && let Some(draft) = &mut self.chat_state.draft_session
                {
                    draft.host = host.clone();
                    draft.cwd = cwd;
                    draft.open_picker = None;
                    self.selection.selected_session_host = Some(host);
                    self.request_draft_commands();
                    self.spawn_shell_draft(cx);
                    true
                } else {
                    false
                };
                if chosen
                    && self.chat_state.draft_session.is_some()
                    && let Some(window) = window
                {
                    self.inputs
                        .prompt_input
                        .update(cx, |input, cx| input.focus(window, cx));
                }
                cx.notify();
                return;
            }
            PaletteMode::DraftCloneTarget { .. } => {
                self.close_palette();
                let PaletteRow::Command { id, .. } = row else {
                    cx.notify();
                    return;
                };
                let chosen = if let Some((host, path)) = id
                    .strip_prefix("pal-draft-clone-open:")
                    .and_then(|choice| serde_json::from_str::<(String, String)>(choice).ok())
                    && let Some(draft) = &mut self.chat_state.draft_session
                {
                    draft.host = host.clone();
                    draft.cwd = Some(path);
                    draft.open_picker = None;
                    self.selection.selected_session_host = Some(host);
                    self.request_draft_commands();
                    self.spawn_shell_draft(cx);
                    true
                } else if let Some((host, name, clone_url)) = id
                    .strip_prefix("pal-draft-clone-target:")
                    .and_then(|choice| {
                        serde_json::from_str::<(String, String, String)>(choice).ok()
                    })
                {
                    self.request_project_dir(host, name, Some(clone_url));
                    true
                } else {
                    false
                };
                if chosen
                    && self.chat_state.draft_session.is_some()
                    && let Some(window) = window
                {
                    self.inputs
                        .prompt_input
                        .update(cx, |input, cx| input.focus(window, cx));
                }
                cx.notify();
                return;
            }
            PaletteMode::PermissionPicker => {
                self.close_palette();
                if let PaletteRow::Command { id, .. } = row
                    && let Some((_, label, permission, _)) = PERMISSION_CHOICES
                        .iter()
                        .find(|(choice, _, _, _)| *choice == id)
                {
                    if self.composer_full_access_disabled() && permission.is_none() {
                        return;
                    }
                    self.update_composer_options(|options| options.permission = *permission, cx);
                    self.notice = Some(format!(
                        "Permission mode: {label}. Applies on the next turn."
                    ));
                }

                cx.notify();
                return;
            }
            PaletteMode::ProactivePicker { session_key } => {
                let query = self.inputs.palette_input.read(cx).value().to_string();
                self.close_palette();
                if let PaletteRow::Command { id, .. } = row {
                    self.apply_proactive_choice(&session_key, &id, &query);
                }
                cx.notify();
                return;
            }
            PaletteMode::ProviderPicker => {
                self.close_palette();
                if let PaletteRow::Command { id, .. } = row
                    && let Some(index) = id
                        .strip_prefix("pal-provider-")
                        .and_then(|i| i.parse::<usize>().ok())
                {
                    let choices = self.provider_choices();
                    if let Some(choice) = choices.get(index) {
                        self.request_harness_switch(choice.clone(), cx);
                    }
                }

                cx.notify();
                return;
            }
            PaletteMode::ShellKillConfirm { target: key } => {
                if matches!(row, PaletteRow::Command { ref id, .. } if id == "pal-shell-kill-confirm")
                {
                    self.dissolve_session_key_confirmed(&key, cx);
                }
                self.palette_state.mode = PaletteMode::ServerShells;
                self.palette_state.selected_index = 0;
                if let Some(window) = window {
                    self.inputs
                        .palette_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                }
                cx.notify();
                return;
            }
            PaletteMode::ServerShells => {
                if let PaletteRow::Session {
                    ref session_key, ..
                } = row
                {
                    let key = session_key.clone();
                    if self.reactivate_session_key(&key, cx) {
                        self.open_session_key_with_tracking(&key, false, cx);
                    }
                }
                self.close_palette();
                cx.notify();
                return;
            }
            PaletteMode::DissolveWorkspace { workspace_id: id } => {
                self.close_palette();
                if matches!(row, PaletteRow::Command { ref id, .. } if id == "workspace.dissolve.confirm")
                {
                    self.dissolve_workspace(&id, cx);
                }
                cx.notify();
                return;
            }
            PaletteMode::MoveSessionToWorkspace { session_key } => {
                let target = match &row {
                    PaletteRow::Command { id, .. } => id.strip_prefix("pal-move-ws-target:"),
                    _ => None,
                };
                let Some(ws_id) = target.map(str::to_string) else {
                    self.palette_state.mode = PaletteMode::MoveSessionToWorkspace { session_key };
                    cx.notify();
                    return;
                };
                self.sidebar_state
                    .workspace_store
                    .assign_session_workspace(&session_key, &ws_id);
                self.cleanup_unmounted_surface_state();
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
                self.close_palette();
                let ws_name = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&ws_id)
                    .map(|ws| ws.name.clone())
                    .unwrap_or_else(|| "workspace".into());
                self.notice = Some(format!("Moved chat to {ws_name}."));
                cx.notify();
                return;
            }
            PaletteMode::PickWorkspaceForArchive => {
                let target = match &row {
                    PaletteRow::Command { id, .. } => id.strip_prefix("pal-ws-archive-pick:"),
                    _ => None,
                };
                if let Some(workspace_id) = target.map(str::to_string) {
                    let name = self
                        .sidebar_state
                        .workspace_store
                        .workspace_by_id(&workspace_id)
                        .map(|w| w.name.clone())
                        .unwrap_or_else(|| "workspace".into());
                    self.close_palette();
                    if self.archive_workspace_by_id(&workspace_id, cx) {
                        self.notice = Some(format!("Archived {name}."));
                    }
                } else {
                    self.close_palette();
                }
                cx.notify();
                return;
            }
            PaletteMode::PickArchivedWorkspaceToRestore => {
                let target = match &row {
                    PaletteRow::Command { id, .. } => id.strip_prefix("pal-ws-restore-pick:"),
                    _ => None,
                };
                let Some(workspace_id) = target.map(str::to_string) else {
                    self.close_palette();
                    cx.notify();
                    return;
                };
                let name = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&workspace_id)
                    .map(|w| w.name.clone())
                    .unwrap_or_else(|| "workspace".into());
                self.close_palette();
                if self.restore_workspace_by_id(&workspace_id, cx) {
                    self.notice = Some(format!("Restored {name}."));
                }
                cx.notify();
                return;
            }
            PaletteMode::PickWorkspaceForDelete => {
                let target = match &row {
                    PaletteRow::Command { id, .. } => id.strip_prefix("pal-ws-delete-pick:"),
                    _ => None,
                };
                let Some(workspace_id) = target.map(str::to_string) else {
                    self.close_palette();
                    cx.notify();
                    return;
                };
                self.open_workspace_management_palette(
                    PaletteMode::ConfirmDeleteWorkspace { workspace_id },
                    window,
                    cx,
                );
                return;
            }
            PaletteMode::ConfirmDeleteWorkspace { workspace_id } => {
                let confirmed = matches!(row, PaletteRow::Command { ref id, .. }
                    if id == "pal-ws-delete-confirm");
                self.close_palette();
                if confirmed {
                    let name = self
                        .sidebar_state
                        .workspace_store
                        .workspace_by_id(&workspace_id)
                        .map(|w| w.name.clone())
                        .unwrap_or_else(|| "workspace".into());
                    if self.delete_workspace_by_id(&workspace_id, cx) {
                        self.notice = Some(format!("Deleted {name}. Chats moved to General."));
                    } else {
                        self.notice = Some(format!("Could not delete {name}."));
                    }
                }
                cx.notify();
                return;
            }
            PaletteMode::AssignSessionGroup { session_key } => {
                if let PaletteRow::Command { id, .. } = row {
                    if id == "pal-group-create" {
                        self.open_workspace_management_palette(
                            PaletteMode::CreateSessionGroup { session_key },
                            window,
                            cx,
                        );
                        return;
                    }
                    let group_id = id.strip_prefix("pal-group-target:");
                    if (group_id.is_some() || id == "pal-group-remove")
                        && self
                            .sidebar_state
                            .workspace_store
                            .assign_session_group(&session_key, group_id)
                    {
                        self.cleanup_unmounted_surface_state();
                        self.persist_workspace_store_if_enabled();
                        self.sync_workspace_to_shared(cx);
                        self.close_palette();
                        cx.notify();
                        return;
                    }
                }
                self.palette_state.mode = PaletteMode::AssignSessionGroup { session_key };
                cx.notify();
                return;
            }
            PaletteMode::CreateSessionGroup { session_key } => {
                let name = self
                    .inputs
                    .palette_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                if !name.is_empty()
                    && matches!(&row, PaletteRow::Command { id, .. } if id == "pal-group-create-confirm")
                {
                    let store = &mut self.sidebar_state.workspace_store;
                    let workspace_id = store.effective_workspace_id(&session_key);
                    let group = store.create_group(&workspace_id, &name, None);
                    store.assign_session_group(&session_key, Some(&group.id));
                    self.cleanup_unmounted_surface_state();
                    self.persist_workspace_store_if_enabled();
                    self.sync_workspace_to_shared(cx);
                    self.close_palette();
                } else {
                    self.palette_state.mode = PaletteMode::CreateSessionGroup { session_key };
                }
                cx.notify();
                return;
            }
            PaletteMode::RenameGroupPicker { workspace_id } => {
                self.palette_state.mode = PaletteMode::RenameGroupPicker {
                    workspace_id: workspace_id.clone(),
                };
                if let PaletteRow::Command { id, .. } = &row
                    && let Some(group_id) = id.strip_prefix("pal-rename-group-pick:")
                    && self
                        .sidebar_state
                        .workspace_store
                        .groups
                        .iter()
                        .any(|group| group.id == group_id && group.workspace_id == workspace_id)
                    && let Some(window) = window
                {
                    self.open_group_rename_prompt(group_id.to_string(), window, cx);
                }
                cx.notify();
                return;
            }
            PaletteMode::RenameGroup { group_id } => {
                self.palette_state.mode = PaletteMode::RenameGroup {
                    group_id: group_id.clone(),
                };
                if matches!(&row, PaletteRow::Command { id, .. } if id == "pal-group-rename-confirm")
                {
                    let draft = self.inputs.palette_input.read(cx).value().to_string();
                    if self.commit_group_rename(&group_id, &draft, cx) {
                        self.close_palette();
                    }
                }
                cx.notify();
                return;
            }
            PaletteMode::RenameWorkspacePicker => {
                let target = match &row {
                    PaletteRow::Command { id, .. } => id.strip_prefix("pal-rename-ws-pick:"),
                    _ => None,
                };
                let Some(workspace_id) = target.map(str::to_string) else {
                    self.palette_state.mode = PaletteMode::RenameWorkspacePicker;
                    cx.notify();
                    return;
                };
                let Some(name) = self
                    .sidebar_state
                    .workspace_store
                    .workspace_by_id(&workspace_id)
                    .map(|ws| ws.name.clone())
                else {
                    self.notice = Some("That workspace no longer exists.".into());
                    self.palette_state.mode = PaletteMode::RenameWorkspacePicker;
                    cx.notify();
                    return;
                };
                self.palette_state.mode = PaletteMode::RenameWorkspace { workspace_id };
                self.palette_state.selected_index = 0;
                self.palette_state.scroll_handle.scroll_to_item(0);
                self.active_modal = ActiveModal::Palette;
                if let Some(window) = window {
                    self.inputs.palette_input.update(cx, |input, cx| {
                        input.set_placeholder("New workspace name…", window, cx);
                        input.set_value(name, window, cx);
                        input.focus(window, cx);
                        input.select_all(window, cx);
                    });
                }
                cx.notify();
                return;
            }
            PaletteMode::RenameWorkspace { workspace_id } => {
                let is_confirm = matches!(
                    &row,
                    PaletteRow::Command { id, .. } if id == "pal-ws-rename-confirm"
                );
                if !is_confirm {
                    self.palette_state.mode = PaletteMode::RenameWorkspace { workspace_id };
                    cx.notify();
                    return;
                }
                let trimmed = self
                    .inputs
                    .palette_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                match self
                    .sidebar_state
                    .workspace_store
                    .rename_workspace(&workspace_id, &trimmed)
                {
                    Ok(()) => {
                        self.cleanup_unmounted_surface_state();
                        self.persist_workspace_store_if_enabled();
                        self.sync_workspace_to_shared(cx);
                        self.close_palette();
                        self.notice = Some(format!("Workspace renamed to “{trimmed}”."));
                    }
                    Err(err) => {
                        self.notice = Some(err.to_string());
                        self.palette_state.mode = PaletteMode::RenameWorkspace { workspace_id };
                    }
                }
                cx.notify();
                return;
            }
            PaletteMode::HostPicker(picker) => {
                if let PaletteRow::Command { id, .. } = row
                    && let Some(idx) = id
                        .strip_prefix("pal-spawn-host-")
                        .and_then(|s| s.parse::<usize>().ok())
                    && let Some(host) = picker.hosts.get(idx)
                {
                    self.start_agent_session_on_host(host.clone(), picker.agent, window, cx);
                } else {
                    self.close_palette();
                }
                return;
            }
            PaletteMode::DirectoryPicker(picker) => {
                self.close_palette();
                let PaletteRow::Command { id, .. } = row else {
                    return;
                };
                if let Some(idx) = id
                    .strip_prefix("pal-spawn-directory-")
                    .and_then(|s| s.parse::<usize>().ok())
                    && let Some(cwd) = picker.directories.get(idx)
                {
                    self.spawn_new_session_on_host(
                        &picker.host,
                        picker.agent,
                        cwd.clone(),
                        None,
                        None,
                        cx,
                    );
                } else if let Some((host, name)) = id
                    .strip_prefix("pal-dir-create-project:")
                    .and_then(|choice| serde_json::from_str::<(String, String)>(choice).ok())
                {
                    self.request_directory_project_dir(picker.agent, host, name, None);
                } else if let Some((host, name, clone_url)) = id
                    .strip_prefix("pal-dir-clone-project:")
                    .and_then(|choice| {
                        serde_json::from_str::<(String, String, String)>(choice).ok()
                    })
                {
                    self.request_directory_project_dir(
                        picker.agent,
                        host,
                        name,
                        Some(clone_url),
                    );
                }
                return;
            }
            PaletteMode::Reminder {
                target,
                wake_on_reply,
                query_clock,
            } => {
                let PaletteRow::Command { id, .. } = row else {
                    self.palette_state.mode = PaletteMode::Reminder {
                        target,
                        wake_on_reply,
                        query_clock,
                    };
                    return;
                };
                let at = if let Some(timestamp) = id.strip_prefix("pal-reminder-custom:") {
                    let Ok(timestamp) = timestamp.parse::<i64>() else {
                        self.palette_state.mode = PaletteMode::Reminder {
                            target,
                            wake_on_reply,
                            query_clock,
                        };
                        return;
                    };
                    Some(timestamp)
                } else if id == "pal-reminder-4" || id == HIBERNATE_INDEFINITE_ID {
                    None
                } else {
                    let resolved = HIBERNATE_PRESETS
                        .iter()
                        .find(|(preset_id, _)| *preset_id == id)
                        .and_then(|(_, query)| {
                            let now = chrono::DateTime::from_timestamp_millis(now_ms)?
                                .with_timezone(&chrono::Local);
                            parse_hibernate_query(query, now)
                        });
                    let Some(resolved) = resolved else {
                        self.notice = Some("That time is unavailable; choose another time".into());
                        self.palette_state.mode = PaletteMode::Reminder {
                            target,
                            wake_on_reply,
                            query_clock,
                        };
                        cx.notify();
                        return;
                    };
                    Some(resolved.timestamp_ms)
                };
                let indefinite = id == HIBERNATE_INDEFINITE_ID;
                match target {
                    ReminderTarget::Sessions(keys) => {
                        let query = self.inputs.palette_input.read(cx).value().to_string();
                        let note = if id.starts_with("pal-reminder-custom:") {
                            None
                        } else {
                            Some(query.as_str())
                        };
                        for key in keys {
                            let Some(session) = self.find_session_by_key(&key) else {
                                continue;
                            };
                            if session.archived {
                                self.reactivate_session_key(&key, cx);
                            }
                            let advance = (at.is_some() || indefinite)
                                && self.main_surface == MainSurface::Chat
                                && self
                                    .selection
                                    .selected_session
                                    .as_ref()
                                    .is_some_and(|s| self.session_key_for(s) == key);
                            let next = advance
                                .then(|| {
                                    self.sidebar_neighbor_after_removal(
                                        &key,
                                        ReorderDirection::Down,
                                    )
                                })
                                .flatten();
                            let store = &mut self.sidebar_state.workspace_store;
                            if indefinite {
                                store.hibernate_session_indefinite(&key, &session, wake_on_reply);
                            } else {
                                store.hibernate_session(&key, &session, at, note, wake_on_reply);
                            }
                            if advance {
                                if let Some((host, session)) =
                                    next.and_then(|key| self.host_for_session_key(&key))
                                {
                                    self.select_session_on_host(host, session, cx);
                                } else {
                                    self.clear_active_session_view(cx);
                                }
                            }
                            self.cleanup_unmounted_surface_state();
                        }
                        self.inbox_state.clear_marks();
                    }
                    ReminderTarget::Workspace(id) => {
                        self.close_palette();
                        let real = self.sidebar_state.workspace_store.is_real_workspace_id(&id);
                        if !real {
                            self.set_workspace_snooze(&id, at, cx);
                        } else if at.is_some() || indefinite {
                            self.hibernate_workspace_by_id(&id, at, wake_on_reply, cx);
                        } else {
                            self.wake_workspace_by_id(&id, cx);
                        }
                        return;
                    }
                }
                self.close_palette();
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
                cx.notify();
                return;
            }
            PaletteMode::OpenBrowserSessions => {
                match &row {
                    PaletteRow::Command { id, .. } if id == "pal-open-browsers-close-all" => {
                        self.close_palette();
                        self.close_all_browser_windows(window, cx);
                    }
                    PaletteRow::Command { id, .. }
                        if id.starts_with("pal-open-browser-session:") =>
                    {
                        let key = id
                            .strip_prefix("pal-open-browser-session:")
                            .unwrap_or_default()
                            .to_string();
                        self.close_palette();
                        if self.find_session_by_key(&key).is_some() {
                            self.open_session_key_with_tracking(&key, false, cx);
                        } else {
                            self.notice =
                                Some("That browser session is no longer open.".into());
                        }
                    }
                    _ => {
                        self.palette_state.mode = PaletteMode::OpenBrowserSessions;
                        cx.notify();
                        return;
                    }
                }
                cx.notify();
                return;
            }

            PaletteMode::Global | PaletteMode::Workspaces | PaletteMode::TabContext { .. } => {
                self.palette_state.mode = mode;
            }
        }
        if matches!(row, PaletteRow::Command { ref id, .. } if id == "pal-cmd-permission-mode") {
            if self
                .selection
                .selected_session
                .as_ref()
                .is_some_and(|s| !s.agent.capabilities().permission)
            {
                self.notice = Some("This harness does not support permission overrides.".into());
                self.close_palette();
                cx.notify();
                return;
            }
            self.chat_state.composer_menu_open = false;
            if let Some(window) = window {
                self.open_palette(window, cx);
            }
            self.palette_state.mode = crate::palette::PaletteMode::PermissionPicker;
            self.palette_state.selected_index = 0;
            self.palette_state.scroll_handle.scroll_to_item(0);
            self.active_modal = ActiveModal::Palette;
            cx.notify();
            return;
        }
        if matches!(row, PaletteRow::Command { ref id, .. } if id == "pal-cmd-proactive-mode") {
            self.open_proactive_picker(window, cx);
            return;
        }
        if matches!(row, PaletteRow::Command { ref id, .. } if id == "pal-cmd-server-shells") {
            self.palette_state.mode = crate::palette::PaletteMode::ServerShells;
            self.palette_state.selected_index = 0;
            self.active_modal = ActiveModal::Palette;
            let hosts: std::collections::HashSet<_> = self
                .session_inputs()
                .iter()
                .map(|input| input.host.to_string())
                .chain(self.connection.host_txs.keys().cloned())
                .chain(std::iter::once(self.current_host_label().to_string()))
                .collect();
            for host in hosts {
                if let Some(tx) = self.tx_for_host(&host) {
                    let _ = tx.send(ClientRequest::ListSessions {
                        limit: Some(200),
                        include_archived: Some(true),
                    });
                }
            }
            if let Some(window) = window {
                self.inputs.palette_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
            }
            cx.notify();
            return;
        }
        if let PaletteRow::Command { id, .. } = &row {
            let mode = match id.as_str() {
                "pal-cmd-ws-folders" => {
                    self.request_project_dirs();
                    let workspace_id = &self.sidebar_state.active_workspace_id;
                    let store = &self.sidebar_state.workspace_store;
                    Some(
                        if !WorkspaceStore::is_smart_filter_scope(
                            workspace_id,
                            self.sidebar_state.active_workspace_view,
                        ) && store.is_real_workspace_id(workspace_id)
                        {
                            PaletteMode::ManageWorkspaceFolders {
                                workspace_id: workspace_id.clone(),
                            }
                        } else {
                            PaletteMode::PickWorkspaceForFolders
                        },
                    )
                }
                "pal-cmd-set-workspace-favicon" if self.favicon_workspace_target().is_none() => {
                    Some(PaletteMode::PickWorkspaceForFavicon { clear: false })
                }
                "pal-cmd-clear-workspace-favicon" if self.favicon_workspace_target().is_none() => {
                    Some(PaletteMode::PickWorkspaceForFavicon { clear: true })
                }
                _ => None,
            };
            if let Some(mode) = mode {
                self.open_workspace_management_palette(mode, window, cx);
                return;
            }
        }
        let explicit_tab_target = self
            .palette_state
            .mode
            .target_session_key()
            .map(str::to_string);
        let target_key = explicit_tab_target
            .clone()
            .or_else(|| self.target_triage_session_key());
        // Marked Inbox rows take over the session commands unless a tab context names one.
        let marked_keys =
            if explicit_tab_target.is_none() && self.main_surface == MainSurface::Inbox {
                self.marked_inbox_session_keys()
            } else {
                Vec::new()
            };
        let target_keys: Vec<String> = if marked_keys.is_empty() {
            target_key.iter().cloned().collect()
        } else {
            marked_keys.clone()
        };

        let favicon_session = explicit_tab_target
            .clone()
            .or_else(|| self.active_sidebar_item_key());
        let favicon_workspace = self.favicon_workspace_target();
        self.close_palette();

        match row {
            PaletteRow::Header(_) => {}
            PaletteRow::Session { session_key, .. } => {
                let reactivate = self
                    .find_session_by_key(&session_key)
                    .is_some_and(|session| {
                        let store = &self.sidebar_state.workspace_store;
                        session.agent == AgentKind::Shell
                            || session.archived
                            || store.session_lifecycle(&session_key, &session, now_ms)
                                != multibot_core::workspaces::SessionLifecycle::Active
                            || store
                                .workspace_by_id(&store.effective_workspace_id(&session_key))
                                .is_some_and(|ws| ws.is_snoozed_at(now_ms))
                    });
                if !reactivate || self.reactivate_session_key(&session_key, cx) {
                    self.open_session_key_with_tracking(&session_key, false, cx);
                }
            }
            PaletteRow::Workspace {
                workspace_id,
                view,
                archived,
                ..
            } => {
                if archived {
                    let _ = self
                        .sidebar_state
                        .workspace_store
                        .restore_workspace(&workspace_id);
                }
                self.sidebar_state
                    .workspace_store
                    .wake_workspace(&workspace_id);
                self.switch_to_workspace_and_select(workspace_id, view, cx);
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
            }
            PaletteRow::Command { id, .. } => {
                self.palette_state.stats.record_command_use(&id, now_ms);
                self.persist_palette_stats_if_enabled();

                if id == "pal-cmd-switch-provider" {
                    if let Some(window) = window {
                        self.open_provider_picker(window, cx);
                    }
                    return;
                }
                if id == "pal-cmd-restart-session" {
                    self.restart_active_session(cx);
                    return;
                }
                if id == "pal-cmd-fork-chat" {
                    self.fork_selected_session(None, cx);
                    return;
                }
                if self.execute_update_palette_command(&id, cx) {
                    cx.notify();
                    return;
                }

                if id == "pal-cmd-move-ws-picker" {
                    let key = explicit_tab_target
                        .as_ref()
                        .or(favicon_session.as_ref())
                        .or(target_key.as_ref())
                        .cloned();
                    if let (Some(key), Some(window)) = (key, window) {
                        self.open_palette(window, cx);
                        self.palette_state.mode =
                            PaletteMode::MoveSessionToWorkspace { session_key: key };
                        self.inputs.palette_input.update(cx, |input, cx| {
                            input.set_placeholder("Move session to workspace…", window, cx);
                        });
                        cx.notify();
                    }
                    return;
                }

                if id == "pal-cmd-ws-archive" {
                    if let Some(window) = window {
                        let active = self.sidebar_state.active_workspace_id.clone();
                        let viewing_real = self
                            .sidebar_state
                            .workspace_store
                            .is_real_workspace_id(&active)
                            && !WorkspaceStore::is_smart_filter_scope(
                                &active,
                                self.sidebar_state.active_workspace_view,
                            );
                        if viewing_real {
                            let name = self
                                .sidebar_state
                                .workspace_store
                                .workspace_by_id(&active)
                                .map(|w| w.name.clone())
                                .unwrap_or_else(|| "workspace".into());
                            self.close_palette();
                            if self.archive_workspace_by_id(&active, cx) {
                                self.notice = Some(format!("Archived {name}."));
                            }
                            cx.notify();
                        } else if self
                            .sidebar_state
                            .workspace_store
                            .real_workspaces()
                            .is_empty()
                        {
                            self.notice = Some("Create a workspace before archiving one.".into());
                            self.close_palette();
                            cx.notify();
                        } else {
                            self.open_workspace_management_palette(
                                PaletteMode::PickWorkspaceForArchive,
                                Some(window),
                                cx,
                            );
                        }
                    }
                    return;
                }

                if id == "pal-cmd-ws-restore" {
                    if let Some(window) = window {
                        if self
                            .sidebar_state
                            .workspace_store
                            .archived_workspaces()
                            .is_empty()
                        {
                            self.notice = Some("No archived workspaces to restore.".into());
                            self.close_palette();
                            cx.notify();
                        } else {
                            self.open_workspace_management_palette(
                                PaletteMode::PickArchivedWorkspaceToRestore,
                                Some(window),
                                cx,
                            );
                        }
                    }
                    return;
                }

                if id == "pal-cmd-ws-move-up" || id == "pal-cmd-ws-move-down" {
                    let delta = if id == "pal-cmd-ws-move-up" { -1 } else { 1 };
                    let active = self.sidebar_state.active_workspace_id.clone();
                    if self
                        .sidebar_state
                        .workspace_store
                        .is_real_workspace_id(&active)
                    {
                        self.move_workspace_by(&active, delta, cx);
                    }
                    return;
                }

                if id == "pal-cmd-ws-reorder" {
                    self.sidebar_state.rename = None;
                    self.sidebar_state.new_workspace_draft = None;
                    self.settings_tab = crate::settings::SettingsTab::Workspaces;
                    self.set_main_surface(MainSurface::Settings);
                    self.close_palette();
                    if let Some(window) = window {
                        self.focus_active_surface_default(window, cx);
                    }
                    cx.notify();
                    return;
                }

                if matches!(
                    id.as_str(),
                    "pal-cmd-group-toggle" | "pal-cmd-group-assign" | "pal-cmd-group-rename"
                ) && self.notice_if_groups_hidden(cx)
                {
                    return;
                }

                if id == "pal-cmd-group-rename" {
                    if let Some(window) = window {
                        let workspace_id = self.sidebar_state.active_workspace_id.clone();
                        let store = &self.sidebar_state.workspace_store;
                        let groups: Vec<_> = store
                            .groups
                            .iter()
                            .filter(|group| group.workspace_id == workspace_id)
                            .map(|group| group.id.clone())
                            .collect();
                        let active_group = self
                            .target_triage_session_key()
                            .and_then(|key| store.session_meta.get(&key))
                            .and_then(|meta| {
                                if workspace_id == STARRED_WORKSPACE_ID {
                                    meta.starred_group_id.as_ref()
                                } else {
                                    meta.group_id.as_ref()
                                }
                            })
                            .filter(|id| groups.contains(id))
                            .cloned();
                        let target =
                            active_group.or_else(|| (groups.len() == 1).then(|| groups[0].clone()));
                        if groups.is_empty() {
                            self.notice = Some("No groups in this workspace.".into());
                            cx.notify();
                            return;
                        }
                        self.open_palette(window, cx);
                        if let Some(group_id) = target {
                            self.open_group_rename_prompt(group_id, window, cx);
                        } else {
                            self.palette_state.mode =
                                PaletteMode::RenameGroupPicker { workspace_id };
                            self.inputs.palette_input.update(cx, |input, cx| {
                                input.set_placeholder("Choose group to rename…", window, cx);
                            });
                        }
                        cx.notify();
                    }
                    return;
                }

                if id == "pal-cmd-ws-rename" {
                    if let Some(window) = window {
                        let active_id = self.sidebar_state.active_workspace_id.clone();
                        let active = self
                            .sidebar_state
                            .workspace_store
                            .workspace_by_id(&active_id)
                            .filter(|ws| ws.is_renamable())
                            .map(|ws| (ws.id.clone(), ws.name.clone()));
                        self.open_palette(window, cx);
                        match active {
                            Some((workspace_id, name)) => {
                                self.palette_state.mode =
                                    PaletteMode::RenameWorkspace { workspace_id };
                                self.inputs.palette_input.update(cx, |input, cx| {
                                    input.set_placeholder("New workspace name…", window, cx);
                                    input.set_value(name, window, cx);
                                    input.focus(window, cx);
                                    input.select_all(window, cx);
                                });
                            }
                            None => {
                                self.palette_state.mode = PaletteMode::RenameWorkspacePicker;
                                self.inputs.palette_input.update(cx, |input, cx| {
                                    input.set_placeholder(
                                        "Choose workspace to rename…",
                                        window,
                                        cx,
                                    );
                                });
                            }
                        }
                        cx.notify();
                    }
                    return;
                }

                if let Some(ws_id) = id.strip_prefix("pal-cmd-wake:") {
                    let ws_id = ws_id.to_string();
                    self.wake_workspace_by_id(&ws_id, cx);
                    self.switch_to_workspace_and_select(ws_id, WorkspaceView::All, cx);
                    return;
                }

                if let Some(ws_id) = id.strip_prefix("pal-cmd-move-ws:") {
                    let keys: Vec<String> = if marked_keys.is_empty() {
                        explicit_tab_target
                            .iter()
                            .chain(&favicon_session)
                            .chain(&target_key)
                            .take(1)
                            .cloned()
                            .collect()
                    } else {
                        marked_keys
                    };
                    if !keys.is_empty() {
                        for key in &keys {
                            self.sidebar_state
                                .workspace_store
                                .assign_session_workspace(key, ws_id);
                        }
                        self.inbox_state.clear_marks();
                        self.cleanup_unmounted_surface_state();
                        self.persist_workspace_store_if_enabled();
                        self.sync_workspace_to_shared(cx);
                    }
                    cx.notify();
                    return;
                }

                if crate::rooms::is_room_palette_command(&id) {
                    self.run_room_palette_command(&id, window, cx);
                    return;
                }
                match id.as_str() {
                    "pal-cmd-set-session-favicon" => {
                        if let Some(key) = favicon_session {
                            self.prompt_favicon_file(key, false, cx);
                        }
                    }
                    "pal-cmd-clear-session-favicon" => {
                        if let Some(key) = favicon_session {
                            self.clear_session_favicon(&key, cx);
                        }
                    }
                    "pal-cmd-set-workspace-favicon" => {
                        if let Some(id) = favicon_workspace {
                            self.prompt_favicon_file(id, true, cx);
                        }
                    }
                    "pal-cmd-clear-workspace-favicon" => {
                        if let Some(id) = favicon_workspace {
                            self.clear_workspace_favicon(&id, cx);
                        }
                    }
                    "pal-cmd-workspaces" => {
                        if let Some(window) = window {
                            self.open_workspace_switcher(window, cx);
                        }
                        return;
                    }
                    "pal-cmd-account-sign-in" | "pal-cmd-account-sign-out" => {
                        self.settings_tab = crate::settings::SettingsTab::Account;
                        self.set_main_surface(MainSurface::Settings);
                        let job = if id == "pal-cmd-account-sign-in" {
                            crate::account::AccountJob::SignIn
                        } else {
                            self.voice.cancel();
                            crate::account::AccountJob::SignOut
                        };
                        self.start_account_job(job, cx);
                    }
                    "pal-cmd-force-send" => {
                        if let Some(window) = window {
                            self.force_send_next_queued(window, cx);
                        }
                    }
                    "pal-cmd-inbox" => {
                        if let Some(win) = window {
                            self.open_inbox_first_split(win, cx);
                        } else {
                            self.inbox_state.lifecycle =
                                multibot_core::workspaces::SessionLifecycle::Active;
                            self.select_first_inbox_split();
                            self.set_main_surface(MainSurface::Inbox);
                        }
                    }
                    "pal-cmd-chat-info" => {
                        if let Some(win) = window {
                            self.toggle_chat_info(win, cx);
                        }
                        return;
                    }
                    "pal-cmd-dictation" => {
                        if let Some(win) = window {
                            self.toggle_dictation(win, cx);
                        }
                        return;
                    }
                    "pal-cmd-voice-call" => {
                        self.toggle_voice_call(cx);
                        return;
                    }
                    "pal-cmd-fullwidth" => {
                        self.toggle_shell_fullscreen(cx);
                    }
                    "pal-cmd-theme-day" | "pal-cmd-theme-night" | "pal-cmd-theme-system" => {
                        let preference = match id.as_str() {
                            "pal-cmd-theme-day" => multibot_core::ThemePreference::Day,
                            "pal-cmd-theme-night" => multibot_core::ThemePreference::Night,
                            _ => multibot_core::ThemePreference::System,
                        };
                        // The window reports the OS look more reliably than the app on Linux.
                        let system = window
                            .as_deref()
                            .map_or_else(|| cx.window_appearance(), |w| w.appearance());
                        self.set_theme_preference(preference, system, cx);
                    }
                    "pal-cmd-keep-in-tray" => {
                        let keep = !self.settings.keep_running_in_tray;
                        self.notice = Some(format!(
                            "Keep running in tray is {}.",
                            if keep { "on" } else { "off" }
                        ));
                        self.set_keep_running_in_tray(keep, cx);
                    }
                    "pal-cmd-fold-updates" => {
                        let fold = !self.settings.fold_old_background_updates;
                        self.notice = Some(format!(
                            "Fold old background updates is {}.",
                            if fold { "on" } else { "off" }
                        ));
                        self.set_fold_old_background_updates(fold, cx);
                    }
                    "pal-cmd-sidebar-groups" => {
                        let show = !self.settings.show_sidebar_groups;
                        self.notice = Some(format!(
                            "Show sidebar groups is {}.",
                            if show { "on" } else { "off" }
                        ));
                        self.set_show_sidebar_groups(show, cx);
                    }
                    "pal-cmd-all-smart-sections" => {
                        let on = !self.settings.all_sidebar_smart_sections;
                        self.notice = Some(format!(
                            "Smart sections in All is {}.",
                            if on { "on" } else { "off" }
                        ));
                        self.set_all_sidebar_smart_sections(on, cx);
                    }
                    "pal-cmd-smart-section-unread"
                    | "pal-cmd-smart-section-proactive"
                    | "pal-cmd-smart-section-idle" => {
                        let section = match id.as_str() {
                            "pal-cmd-smart-section-unread" => SmartSection::Unread,
                            "pal-cmd-smart-section-proactive" => SmartSection::Proactive,
                            _ => SmartSection::Idle,
                        };
                        // While Smart sections is off every section is hidden, so this shows it.
                        let shown = !self
                            .settings
                            .all_sidebar_smart_sections_config()
                            .shows(section);
                        self.notice = Some(format!(
                            "Smart section {} is {}.",
                            section.label(),
                            if shown { "on" } else { "off" }
                        ));
                        self.set_smart_section_shown(section, shown, cx);
                    }
                    "pal-cmd-quit" => {
                        crate::tray_policy::quit_app(cx);
                        return;
                    }
                    "pal-cmd-toggle-terminal" => {
                        self.toggle_terminal_pane(cx);
                        return;
                    }
                    "pal-cmd-terminal-open-cli" => {
                        if self.open_active_session_in_cli(cx)
                            && let Some(win) = window
                        {
                            self.focus_terminal_pane(win, cx);
                        }
                        return;
                    }
                    "pal-cmd-ws-browser-profile" => {
                        if let Some(workspace) = self.browser_profile_workspace() {
                            let id = workspace.id.clone();
                            let own = !workspace.own_browser_profile;
                            if let Some(name) = self.set_workspace_own_browser_profile(&id, own, cx)
                            {
                                let profile = if own { "its own" } else { "the shared" };
                                self.notice = Some(format!(
                                    "{name} now uses {profile} browser profile. Reopen the browser or run Browser: Sign in to Google."
                                ));
                            }
                        }
                    }
                    "pal-browser-google-signin" => {
                        if let Some(win) = window {
                            self.start_browser_google_signin(win, cx);
                        }
                    }
                    "pal-cmd-browser-toggle" => {
                        if let Some(win) = window {
                            self.toggle_browser_pane(win, cx);
                        }
                    }
                    "pal-cmd-browser-swap" => {
                        if let Some(win) = window {
                            self.focus_browser_pane(win, cx);
                        }
                    }
                    "pal-cmd-browser-close-all" => {
                        self.close_all_browser_windows(window, cx);
                        return;
                    }
                    "pal-cmd-browser-open-sessions" => {
                        if self.all_open_browser_sessions().is_empty() {
                            self.notice = Some("No browser windows are open.".into());
                            cx.notify();
                            return;
                        }
                        match window {
                            Some(win) => {
                                self.open_palette(win, cx);
                                self.palette_state.mode = PaletteMode::OpenBrowserSessions;
                                self.palette_state.selected_index = 0;
                                self.palette_state.scroll_handle.scroll_to_item(0);
                                self.inputs.palette_input.update(cx, |input, cx| {
                                    input.set_placeholder(
                                        "Filter open browser sessions…",
                                        win,
                                        cx,
                                    );
                                    input.set_value("", win, cx);
                                    input.focus(win, cx);
                                });
                            }
                            None => {
                                self.active_modal = ActiveModal::Palette;
                                self.palette_state.reset();
                                self.palette_state.mode = PaletteMode::OpenBrowserSessions;
                                self.palette_state.selected_index = 0;
                                self.palette_state.scroll_handle.scroll_to_item(0);
                            }
                        }
                        cx.notify();
                        return;
                    }
                    "pal-cmd-toggle-computer-view" => {
                        // The palette runs over the chat surface; the pane docks beside it.
                        if let Some(win) = window {
                            self.toggle_computer_view(win, cx);
                        }
                        return;
                    }
                    "pal-cmd-hosts" => {
                        self.settings_tab = crate::settings::SettingsTab::Hosts;
                        self.set_main_surface(MainSurface::Settings);
                    }
                    "pal-cmd-settings" => {
                        self.sidebar_state.rename = None;
                        self.sidebar_state.new_workspace_draft = None;
                        self.set_main_surface(MainSurface::Settings);
                        self.request_visible_usage_limits(cx);
                    }
                    "pal-cmd-usage-limits" => self.open_usage_limits(cx),
                    "pal-cmd-sidebar" => {
                        self.cycle_sidebar_mode_synced(cx);
                        if let Some(win) = window
                            && self.sidebar_state.mode == SidebarMode::Open
                            && (self.is_sidebar_rename_mounted()
                                || self.is_sidebar_workspace_draft_mounted())
                        {
                            self.focus_sidebar(win, cx);
                        }
                        return;
                    }
                    "pal-cmd-sidebar-open" => {
                        self.set_sidebar_mode_synced(SidebarMode::Open, cx);
                        if let Some(win) = window
                            && (self.is_sidebar_rename_mounted()
                                || self.is_sidebar_workspace_draft_mounted())
                        {
                            self.focus_sidebar(win, cx);
                        }
                        return;
                    }
                    "pal-cmd-sidebar-rail" => {
                        self.set_sidebar_mode_synced(SidebarMode::Collapsed, cx);
                        return;
                    }
                    "pal-cmd-sidebar-hide" => {
                        self.set_sidebar_mode_synced(SidebarMode::Hidden, cx);
                        return;
                    }
                    "pal-cmd-unread-only" => {
                        self.toggle_unread_only(cx);
                        return;
                    }
                    "pal-cmd-group-toggle" => {
                        if let Some(ref key) = target_key {
                            let ws_id = if self.sidebar_state.active_workspace_id
                                == multibot_core::workspaces::ALL_WORKSPACES_ID
                            {
                                self.sidebar_state
                                    .workspace_store
                                    .effective_workspace_id(key)
                            } else {
                                self.sidebar_state.active_workspace_id.clone()
                            };
                            if self
                                .sidebar_state
                                .workspace_store
                                .toggle_session_group_collapsed(key, &ws_id)
                                .is_some()
                            {
                                self.sidebar_state.rename = None;
                                self.cleanup_unmounted_surface_state();
                                self.persist_workspace_store_if_enabled();
                            }
                        } else {
                            self.toggle_active_group(cx);
                            return;
                        }
                    }
                    "pal-cmd-group-assign" => {
                        if let Some(session_key) =
                            explicit_tab_target.or(favicon_session).or(target_key)
                        {
                            self.open_workspace_management_palette(
                                PaletteMode::AssignSessionGroup { session_key },
                                window,
                                cx,
                            );
                        }
                        return;
                    }
                    "pal-cmd-window" => {
                        self.open_extra_window(cx);
                    }
                    "pal-cmd-shortcuts" => {
                        self.active_modal = ActiveModal::Shortcuts;
                    }
                    "pal-cmd-ws-starred" => {
                        self.switch_to_workspace_and_select(
                            multibot_core::workspaces::STARRED_WORKSPACE_ID.to_string(),
                            WorkspaceView::All,
                            cx,
                        );
                        return;
                    }
                    "pal-cmd-ws-proactive" => {
                        self.switch_to_workspace_and_select(
                            multibot_core::workspaces::ALL_WORKSPACES_ID.to_string(),
                            WorkspaceView::Proactive,
                            cx,
                        );
                        return;
                    }
                    "pal-cmd-ws-all" => {
                        self.switch_to_workspace_and_select(
                            multibot_core::workspaces::ALL_WORKSPACES_ID.to_string(),
                            WorkspaceView::All,
                            cx,
                        );
                        return;
                    }
                    "pal-cmd-ws-new" => {
                        let next_num = self.sidebar_state.workspace_store.workspaces.len() + 1;
                        if let Ok(ws) = self
                            .sidebar_state
                            .workspace_store
                            .create_workspace(&format!("Workspace {next_num}"), None)
                        {
                            self.switch_to_workspace_and_select(ws.id, WorkspaceView::All, cx);
                            self.persist_workspace_store_if_enabled();
                        }
                    }
                    "pal-cmd-remind" => {
                        if let (Some(target), Some(window)) =
                            (ReminderTarget::sessions(target_keys), window)
                        {
                            self.open_reminder_picker(target, window, cx);
                        }
                        return;
                    }
                    "pal-cmd-ws-snooze" => {
                        let id = self.sidebar_state.active_workspace_id.clone();
                        if let Some(window) = window {
                            self.open_reminder_picker(ReminderTarget::Workspace(id), window, cx);
                        }
                        return;
                    }
                    "workspace.dissolve" => {
                        if let Some(window) = window {
                            self.request_dissolve_workspace(window, cx);
                        }
                        return;
                    }
                    "workspace.delete" => {
                        let Some(window) = window else {
                            return;
                        };
                        let cur = self.sidebar_state.active_workspace_id.clone();
                        let viewing_real = self
                            .sidebar_state
                            .workspace_store
                            .is_real_workspace_id(&cur)
                            && !WorkspaceStore::is_smart_filter_scope(
                                &cur,
                                self.sidebar_state.active_workspace_view,
                            );
                        if self
                            .sidebar_state
                            .workspace_store
                            .real_workspaces()
                            .is_empty()
                        {
                            self.notice = Some("Create a workspace before deleting one.".into());
                            cx.notify();
                        } else if viewing_real {
                            self.open_workspace_management_palette(
                                PaletteMode::ConfirmDeleteWorkspace { workspace_id: cur },
                                Some(window),
                                cx,
                            );
                        } else {
                            self.open_workspace_management_palette(
                                PaletteMode::PickWorkspaceForDelete,
                                Some(window),
                                cx,
                            );
                        }
                        return;
                    }
                    "pal-cmd-rename" => {
                        if let Some(key) = explicit_tab_target {
                            // Tab-context rename for an explicit session `key`: never silently
                            // hijack a different Inbox row or start an unmounted rename.
                            if let Some(sess) = self.find_sidebar_item(&key) {
                                if self.sidebar_state.mode == SidebarMode::Open
                                    && self.is_session_rendered_in_open_sidebar(&key)
                                {
                                    if self.main_surface == MainSurface::Chat {
                                        self.dismiss_conflicting_chat_overlays_for_rename();
                                    }
                                    if let Some(win) = window {
                                        self.start_sidebar_rename_with_window(key, win, cx);
                                    } else {
                                        self.start_sidebar_rename(key, cx);
                                    }
                                } else if self.main_surface == MainSurface::Inbox
                                    && self.is_session_rendered_in_inbox(&key)
                                {
                                    let keys = self.inbox_row_keys();
                                    if let Some(idx) = keys.iter().position(|k| *k == key) {
                                        self.inbox_state.select_row(idx, &keys);
                                    }
                                    let current = self
                                        .sidebar_state
                                        .workspace_store
                                        .effective_title(&key, &sess.title)
                                        .to_string();
                                    self.sidebar_state.rename = None;
                                    self.inbox_state.rename =
                                        Some(InlineRenameState::new(key, sess.id, current));
                                    if let Some(win) = window {
                                        self.focus_inbox(win, cx);
                                    }
                                    cx.notify();
                                } else {
                                    // Target is not mounted in Open sidebar or Inbox (e.g.
                                    // right-clicked a Collapsed rail avatar while on Inbox or
                                    // another Chat session): switch to Chat for that session so
                                    // `#header-rename-input` is visibly mounted and focused.
                                    self.open_session_key_with_tracking(&key, false, cx);
                                    self.dismiss_conflicting_chat_overlays_for_rename();
                                    if let Some(win) = window {
                                        self.start_sidebar_rename_with_window(key, win, cx);
                                    } else {
                                        self.start_sidebar_rename(key, cx);
                                    }
                                }
                            }
                            return;
                        }

                        // Global `Ctrl+K -> Rename session` (no explicit tab target).
                        if self.main_surface == MainSurface::Inbox {
                            if let Some(inbox_key) = self.selected_inbox_session_key()
                                && self.is_session_rendered_in_inbox(&inbox_key)
                                && let Some(sess) = self.find_session_by_key(&inbox_key)
                            {
                                let current = self
                                    .sidebar_state
                                    .workspace_store
                                    .effective_title(&inbox_key, &sess.title)
                                    .to_string();
                                self.sidebar_state.rename = None;
                                self.inbox_state.rename =
                                    Some(InlineRenameState::new(inbox_key, sess.id, current));
                                if let Some(win) = window {
                                    self.focus_inbox(win, cx);
                                }
                                cx.notify();
                            } else if self.sidebar_state.mode == SidebarMode::Open
                                && let Some(key) = target_key
                                && self.is_session_rendered_in_open_sidebar(&key)
                            {
                                if let Some(win) = window {
                                    self.start_sidebar_rename_with_window(key, win, cx);
                                } else {
                                    self.start_sidebar_rename(key, cx);
                                }
                            }
                            return;
                        }

                        if let Some(key) = target_key {
                            if self.can_mount_sidebar_rename(&key) {
                                if self.main_surface == MainSurface::Chat {
                                    self.dismiss_conflicting_chat_overlays_for_rename();
                                }
                                if let Some(win) = window {
                                    self.start_sidebar_rename_with_window(key, win, cx);
                                } else {
                                    self.start_sidebar_rename(key, cx);
                                }
                            }
                            return;
                        }
                    }
                    "pal-cmd-favorite" => {
                        self.reset_list_order(cx);
                        if let Some(ref key) = target_key {
                            self.sidebar_state.workspace_store.toggle_favorite(key);
                            self.cleanup_unmounted_surface_state();
                            self.persist_workspace_store_if_enabled();
                        } else {
                            self.toggle_active_favorite(cx);
                            return;
                        }
                    }
                    "pal-cmd-pin" => {
                        self.reset_list_order(cx);
                        if let Some(ref key) = target_key {
                            let in_starred =
                                self.sidebar_state.active_workspace_id == STARRED_WORKSPACE_ID;
                            self.sidebar_state
                                .workspace_store
                                .toggle_pin(key, in_starred);
                            self.cleanup_unmounted_surface_state();
                            self.persist_workspace_store_if_enabled();
                        }
                    }
                    "pal-cmd-mark-unread" => {
                        self.toggle_unread_batch(&target_keys, cx);
                    }
                    "pal-cmd-waiting" => {
                        self.mark_done_or_inbox_batch(&target_keys, cx);
                    }
                    "pal-cmd-undo-waiting" => {
                        if let Some(key) = self.sidebar_state.workspace_store.undo_last_waiting() {
                            self.reactivate_session_key(&key, cx);
                            self.persist_workspace_store_if_enabled();
                        }
                    }
                    "pal-cmd-inbox-exclude" => {
                        if let Some(ref key) = target_key {
                            self.sidebar_state
                                .workspace_store
                                .toggle_inbox_excluded(key);
                            self.cleanup_unmounted_surface_state();
                            self.persist_workspace_store_if_enabled();
                        }
                    }
                    "session.delete" => {
                        self.dissolve_session_keys(&target_keys, cx);
                    }
                    "pal-cmd-archive-session" => {
                        if let Some(ref key) = target_key {
                            self.reactivate_session_key(key, cx);
                        }
                    }
                    "pal-view-done" | "pal-view-hibernated" | "pal-view-dissolved" => {
                        let lifecycle = match id.as_str() {
                            "pal-view-done" => multibot_core::workspaces::SessionLifecycle::Done,
                            "pal-view-hibernated" => {
                                multibot_core::workspaces::SessionLifecycle::Hibernated
                            }
                            _ => multibot_core::workspaces::SessionLifecycle::Dissolved,
                        };
                        if let Some(window) = window {
                            self.open_lifecycle_view(lifecycle, window, cx);
                        }
                    }
                    "pal-cmd-copy-id" => {
                        if let Some(ref key) = target_key {
                            cx.write_to_clipboard(ClipboardItem::new_string(key.clone()));
                            self.notice = Some(format!("Session ID: {key}"));
                        }
                    }
                    "pal-cmd-refresh" => {
                        self.refresh_all_hosts();
                        self.refresh_rooms_all_hosts();
                    }
                    "pal-cmd-usage" => {
                        self.notice = Some(format!(
                            "Multibot v{} · {} · {}",
                            multibot_proto::build_version(),
                            self.footprint_label,
                            self.connection.connection_status
                        ));
                    }
                    "pal-cmd-reply-message" | "pal-cmd-copy-message" => {
                        if let Some(window) = window {
                            let action = if id == "pal-cmd-reply-message" {
                                MessageMenuAction::Reply
                            } else {
                                MessageMenuAction::Copy
                            };
                            self.execute_focused_message_action(action, window, cx);
                        }
                        return;
                    }
                    "pal-cmd-copy-code" => {
                        self.copy_latest_code_block(cx);
                        return;
                    }
                    "pal-cmd-expand-table" => {
                        if self.expand_best_table(cx)
                            && let Some(win) = window
                        {
                            self.focus_table_modal(win, cx);
                        }
                        return;
                    }
                    "pal-cmd-toggle-tools" => {
                        self.toggle_all_tool_steps(cx);
                        return;
                    }
                    "pal-cmd-toggle-todos" => {
                        self.toggle_todo_drawer(cx);
                        return;
                    }
                    "pal-cmd-load-older" => {
                        self.load_older_history(cx);
                        return;
                    }
                    "pal-cmd-interrupt" => {
                        self.interrupt_active_session(cx);
                        return;
                    }
                    "pal-cmd-spawn-claude"
                    | "pal-cmd-spawn-codex"
                    | "pal-cmd-spawn-antigravity"
                    | "pal-cmd-spawn-pi"
                    | "pal-cmd-spawn-shell" => {
                        let agent = match id.as_str() {
                            "pal-cmd-spawn-claude" => AgentKind::Claude,
                            "pal-cmd-spawn-codex" => AgentKind::Codex,
                            "pal-cmd-spawn-antigravity" => AgentKind::Antigravity,
                            "pal-cmd-spawn-shell" => AgentKind::Shell,
                            _ => AgentKind::Pi,
                        };
                        self.start_agent_session(agent, window, cx);
                        return;
                    }
                    "pal-cmd-unarchive-session" => {
                        if let Some(ref key) = target_key
                            && self.find_session_by_key(key).is_some_and(|session| {
                                self.sidebar_state.workspace_store.session_lifecycle(
                                    key,
                                    &session,
                                    now_unix_ms(),
                                ) == multibot_core::workspaces::SessionLifecycle::Dissolved
                            })
                        {
                            self.reactivate_session_key(key, cx);
                        } else {
                            self.reactivate_last_dissolved(cx);
                        }
                        return;
                    }
                    _ => {}
                }
                self.sync_workspace_to_shared(cx);
                cx.notify();
            }
        }
    }
}
