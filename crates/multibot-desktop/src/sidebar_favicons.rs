use super::*;
use crate::state::SharedAppStore;
use multibot_core::favicons::{
    favicon_needs_dark_backing, import_favicon_to_dir, repo_favicon_filename,
    resolve_cached_favicon_path,
};
use std::path::PathBuf;

impl MultibotView {
    pub(crate) fn render_session_favicon_image(
        &self,
        session_key: &str,
        prefix: &str,
        size: f32,
    ) -> Option<gpui_kit::AnyElement> {
        let name = if let Some(name) = self
            .sidebar_state
            .workspace_store
            .resolve_session_favicon(session_key)
        {
            // An explicit override wins even while its local file is unavailable.
            name.to_string()
        } else {
            let session = self.find_session_by_key(session_key)?;
            repo_favicon_filename(session.repo_favicon_hash.as_deref()?)?
        };
        self.render_favicon_file(&name, session_key, prefix, size)
    }

    /// True when `name` is light ink on a transparent canvas that needs a dark tile on Day.
    pub(crate) fn favicon_needs_day_backing(&self, name: &str) -> bool {
        theme::is_day()
            && self
                .sidebar_state
                .favicon_needs_backing
                .get(name)
                .copied()
                .unwrap_or(false)
    }

    /// Renders the cached favicon file `name`, backed by a dark tile on Day when needed.
    /// Element ids are `{prefix}-favicon-{key}` and `{prefix}-favicon-tile-{key}`.
    pub(crate) fn render_favicon_file(
        &self,
        name: &str,
        key: &str,
        prefix: &str,
        size: f32,
    ) -> Option<gpui_kit::AnyElement> {
        let path = self.sidebar_state.favicon_paths.get(name)?;
        // Light ink on a transparent canvas vanishes on Alabaster Paper: back it with a dark tile.
        let backed = self.favicon_needs_day_backing(name);
        let inset = if backed { (size * 0.15).round().max(1.0) } else { 0.0 };
        let image = gpui_kit::img(path.clone())
            .id(format!("{prefix}-favicon-{key}"))
            .test_support()
            .size(px(size - inset * 2.0))
            .flex_shrink_0()
            .rounded(px(3.0));
        if !backed {
            return Some(image.into_any_element());
        }
        Some(
            div()
                .id(format!("{prefix}-favicon-tile-{key}"))
                .test_support()
                .size(px(size))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .bg(theme::favicon_backing_tile())
                .child(image)
                .into_any_element(),
        )
    }

    pub(crate) fn render_session_favicon(
        &self,
        session_key: &str,
        agent: AgentKind,
        prefix: &str,
    ) -> impl IntoElement {
        div()
            .id(format!("{prefix}-icon-{session_key}"))
            .test_support()
            .flex_shrink_0()
            .w(px(16.0))
            .h(px(16.0))
            .child(
                self.render_session_favicon_image(session_key, prefix, 16.0)
                    .unwrap_or_else(|| {
                        lucide_icon(
                            if is_room_session_key(session_key) {
                                icons::USERS
                            } else if agent == AgentKind::Shell {
                                icons::TERMINAL
                            } else {
                                icons::FOLDER
                            },
                            16.0,
                        )
                        .text_color(theme::text_muted())
                        .into_any_element()
                    }),
            )
    }

    fn favicon_directory(&self, cx: &Context<Self>) -> anyhow::Result<PathBuf> {
        if self.is_disk_persistence_enabled(cx) {
            Ok(multibot_core::MultibotSettings::favicons_dir())
        } else {
            self.sidebar_state
                .favicon_dir_override
                .clone()
                .ok_or_else(|| {
                    anyhow::anyhow!("favicon test directory is required without disk persistence")
                })
        }
    }

    pub(crate) fn refresh_favicon_paths(&mut self, cx: &mut Context<Self>) -> bool {
        let mut paths = std::collections::HashMap::new();
        let Ok(dir) = self.favicon_directory(cx) else {
            return false;
        };
        let store = &self.sidebar_state.workspace_store;
        for name in store
            .workspaces
            .iter()
            .filter_map(|w| w.favicon.as_ref())
            .chain(
                store
                    .session_meta
                    .values()
                    .filter_map(|m| m.favicon.as_ref()),
            )
        {
            if let Some(path) = resolve_cached_favicon_path(&dir, name) {
                paths.insert(name.clone(), path);
            }
        }
        for input in self.session_inputs() {
            if store.resolve_session_favicon(&input.key).is_some() {
                continue;
            }
            let Some(hash) = input.summary.repo_favicon_hash.as_deref() else {
                continue;
            };
            let Some(name) = repo_favicon_filename(hash) else {
                continue;
            };
            if let Some(path) = resolve_cached_favicon_path(&dir, &name) {
                paths.insert(name, path);
                continue;
            }
            let Some(cwd) = input.summary.cwd.as_ref() else {
                continue;
            };
            if !cx.has_global::<SharedAppStore>()
                || cx
                    .global::<SharedAppStore>()
                    .repo_favicon_requests
                    .contains_key(hash)
            {
                continue;
            }
            if let Some(tx) = self.tx_for_host(input.host)
                && tx
                    .send(ClientRequest::GetRepoFavicon { cwd: cwd.clone() })
                    .is_ok()
            {
                cx.global_mut::<SharedAppStore>()
                    .repo_favicon_requests
                    .insert(
                        hash.to_string(),
                        crate::state::RepoFaviconRequest {
                            host: input.host.to_string(),
                            cwd: cwd.clone(),
                            dir: dir.clone(),
                            importing: false,
                        },
                    );
            }
        }
        // Names are content hashes, so each icon is decoded once and the answer never goes stale.
        let backing = &mut self.sidebar_state.favicon_needs_backing;
        backing.retain(|name, _| paths.contains_key(name));
        for (name, path) in &paths {
            backing
                .entry(name.clone())
                .or_insert_with(|| favicon_needs_dark_backing(path));
        }
        let changed = paths != self.sidebar_state.favicon_paths;
        self.sidebar_state.favicon_paths = paths;
        changed
    }

    fn favicon_changed(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.refresh_favicon_paths(cx);
        if self.is_disk_persistence_enabled(cx) {
            let _ = crate::workspace_persistence::save(&self.sidebar_state.workspace_store);
        }
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    /// Synchronous import used by tests; the picker imports off the UI thread instead.
    #[cfg(test)]
    pub(crate) fn apply_session_favicon_file(
        &mut self,
        session_key: &str,
        source: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let dir = self.favicon_directory(cx)?;
        let filename = import_favicon_to_dir(source, &dir)?;
        self.apply_imported_favicon(session_key, false, filename, cx)
    }

    #[cfg(test)]
    pub(crate) fn apply_workspace_favicon_file(
        &mut self,
        workspace_id: &str,
        source: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let dir = self.favicon_directory(cx)?;
        let filename = import_favicon_to_dir(source, &dir)?;
        self.apply_imported_favicon(workspace_id, true, filename, cx)
    }

    fn apply_imported_favicon(
        &mut self,
        target: &str,
        workspace: bool,
        filename: String,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        if workspace {
            anyhow::ensure!(
                self.sidebar_state
                    .workspace_store
                    .workspace_by_id(target)
                    .is_some(),
                "workspace no longer exists"
            );
            self.sidebar_state
                .workspace_store
                .set_workspace_favicon(target, Some(filename));
        } else {
            self.sidebar_state
                .workspace_store
                .set_session_favicon(target, Some(filename));
        }
        self.favicon_changed(cx);
        Ok(())
    }

    pub(crate) fn clear_session_favicon(&mut self, session_key: &str, cx: &mut Context<Self>) {
        self.sidebar_state
            .workspace_store
            .set_session_favicon(session_key, None);
        self.favicon_changed(cx);
    }

    pub(crate) fn clear_workspace_favicon(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        self.sidebar_state
            .workspace_store
            .set_workspace_favicon(workspace_id, None);
        self.favicon_changed(cx);
    }

    pub(crate) fn favicon_workspace_target(&self) -> Option<String> {
        let store = &self.sidebar_state.workspace_store;
        if let Some(key) = self.palette_state.mode.target_session_key() {
            let id = store.effective_workspace_id(key);
            return store.is_real_workspace_id(&id).then_some(id);
        }
        let id = &self.sidebar_state.active_workspace_id;
        (!WorkspaceStore::is_smart_filter_scope(id, self.sidebar_state.active_workspace_view)
            && store.is_real_workspace_id(id))
        .then(|| id.clone())
    }

    pub(crate) fn prompt_favicon_file(
        &mut self,
        target: String,
        workspace: bool,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if workspace {
                    "Choose workspace favicon"
                } else {
                    "Choose session favicon"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => match this.update(cx, |this, cx| this.favicon_directory(cx)) {
                        Ok(Ok(dir)) => {
                            // Decoding and downscaling a photo must never block the UI thread.
                            let imported = cx
                                .background_executor()
                                .spawn(async move { import_favicon_to_dir(&path, &dir) })
                                .await;
                            imported.and_then(|filename| {
                                this.update(cx, |this, cx| {
                                    this.apply_imported_favicon(&target, workspace, filename, cx)
                                })
                                .unwrap_or_else(Err)
                            })
                        }
                        Ok(Err(err)) => Err(err),
                        Err(err) => Err(err),
                    },
                    None => Ok(()),
                },
                Ok(Ok(None)) => Ok(()),
                Ok(Err(err)) => Err(err),
                Err(err) => Err(err.into()),
            };
            if let Err(err) = result {
                let _ = this.update(cx, |this, cx| {
                    this.notice = Some(format!("Could not set favicon: {err}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
