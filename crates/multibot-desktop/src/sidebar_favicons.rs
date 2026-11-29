use super::*;
use multibot_core::favicons::{import_favicon_to_dir, resolve_cached_favicon_path};
use std::path::{Path, PathBuf};

impl MultibotView {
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

    pub(crate) fn refresh_favicon_paths(&mut self, cx: &Context<Self>) {
        self.sidebar_state.favicon_paths.clear();
        let Ok(dir) = self.favicon_directory(cx) else {
            return;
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
                self.sidebar_state.favicon_paths.insert(name.clone(), path);
            }
        }
    }

    fn favicon_changed(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.refresh_favicon_paths(cx);
        if self.is_disk_persistence_enabled(cx) {
            let _ = self.sidebar_state.workspace_store.save();
        }
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    pub(crate) fn apply_session_favicon_file(
        &mut self,
        session_key: &str,
        source: &Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let filename = import_favicon_to_dir(source, &self.favicon_directory(cx)?)?;
        self.sidebar_state
            .workspace_store
            .set_session_favicon(session_key, Some(filename));
        self.favicon_changed(cx);
        Ok(())
    }

    pub(crate) fn apply_workspace_favicon_file(
        &mut self,
        workspace_id: &str,
        source: &Path,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.sidebar_state
                .workspace_store
                .workspace_by_id(workspace_id)
                .is_some(),
            "workspace no longer exists"
        );
        let filename = import_favicon_to_dir(source, &self.favicon_directory(cx)?)?;
        self.sidebar_state
            .workspace_store
            .set_workspace_favicon(workspace_id, Some(filename));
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
            return store.workspace_by_id(&id).map(|w| w.id.clone());
        }
        store
            .workspace_by_id(&self.sidebar_state.active_workspace_id)
            .map(|w| w.id.clone())
            .or_else(|| {
                let session = self.selection.selected_session.as_ref()?;
                let id = store.effective_workspace_id(&self.session_key_for(session));
                store.workspace_by_id(&id).map(|w| w.id.clone())
            })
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
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        this.update(cx, |this, cx| {
                            if workspace {
                                this.apply_workspace_favicon_file(&target, path, cx)
                            } else {
                                this.apply_session_favicon_file(&target, path, cx)
                            }
                        })
                        .unwrap_or_else(|err| Err(err.into()))
                    } else {
                        Ok(())
                    }
                }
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
