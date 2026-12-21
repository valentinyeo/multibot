use crate::app::MultibotView;
use gpui_kit::{Context, Window};
use multibot_core::browser_pane::BrowserProfileSpec;

fn merge_open_browser_entry(
    by_key: &mut std::collections::HashMap<String, Option<String>>,
    key: &str,
    url: Option<String>,
) {
    by_key
        .entry(key.to_owned())
        .and_modify(|existing| {
            if existing.is_none() && url.is_some() {
                *existing = url.clone();
            }
        })
        .or_insert(url);
}

impl MultibotView {
    /// Every open docked browser across local and sibling windows, deduplicated by
    /// `session_key` with a known URL preferred and sorted deterministically.
    pub(crate) fn all_open_browser_sessions(&self) -> Vec<(String, Option<String>)> {
        let mut by_key = std::collections::HashMap::new();
        #[cfg(any(windows, test))]
        for key in self.browser.model.open_sessions() {
            let url = self.browser.model.tab(key).and_then(|tab| tab.url.clone());
            merge_open_browser_entry(&mut by_key, key, url);
        }
        for (key, url) in &self.shared_open_browsers {
            merge_open_browser_entry(&mut by_key, key, url.clone());
        }
        let mut list: Vec<_> = by_key.into_iter().collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    /// Stops and forgets every local docked browser pane without touching sibling windows.
    pub(crate) fn clear_local_browser_panes(&mut self) {
        #[cfg(any(windows, test))]
        {
            #[cfg(windows)]
            let keys = {
                let mut keys: Vec<String> = self
                    .browser
                    .model
                    .open_sessions()
                    .map(str::to_owned)
                    .collect();
                for key in self.browser.tabs.keys() {
                    if !keys.iter().any(|existing| existing == key) {
                        keys.push(key.clone());
                    }
                }
                keys
            };
            #[cfg(not(windows))]
            let keys: Vec<String> = self
                .browser
                .model
                .open_sessions()
                .map(str::to_owned)
                .collect();
            self.browser.model.close_all();
            #[cfg(windows)]
            {
                for key in &keys {
                    self.browser.place(key, None);
                    self.browser.stop_tab(key);
                }
                self.browser.focus_on_show = None;
            }
            #[cfg(not(windows))]
            let _ = keys;
        }
    }

    /// Sibling window response to `browser_close_all_seq`: closes local panes and clears its
    /// shared entry without bumping the sequence again.
    pub(crate) fn close_local_browser_panes_on_close_all(&mut self, cx: &mut Context<Self>) {
        self.clear_local_browser_panes();
        if cx.has_global::<crate::state::SharedAppStore>() {
            let view_id = self.sync.view_id;
            {
                let store = cx.global_mut::<crate::state::SharedAppStore>();
                if store.open_browser_sessions.remove(&view_id).is_some() {
                    store.bump_revision();
                }
            }
            self.shared_open_browsers = cx
                .global::<crate::state::SharedAppStore>()
                .merged_open_browser_sessions();
        } else {
            self.shared_open_browsers.clear();
        }
        cx.notify();
    }

    pub(crate) fn close_all_browser_windows(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> usize {
        let count = self.all_open_browser_sessions().len();
        self.clear_local_browser_panes();
        if cx.has_global::<crate::state::SharedAppStore>() {
            let view_id = self.sync.view_id;
            {
                let store = cx.global_mut::<crate::state::SharedAppStore>();
                store.open_browser_sessions.remove(&view_id);
                store.browser_close_all_seq = store.browser_close_all_seq.wrapping_add(1);
                self.last_browser_close_all_seq = store.browser_close_all_seq;
                store.bump_revision();
            }
            self.shared_open_browsers.clear();
        } else {
            self.shared_open_browsers.clear();
        }
        #[cfg(windows)]
        if let Some(win) = window {
            self.focus_browser_composer(win, cx);
        }
        #[cfg(not(windows))]
        let _ = window;
        self.notice = Some(match count {
            0 => "No browser windows are open.".into(),
            1 => "Closed 1 browser window.".into(),
            count => format!("Closed {count} browser windows."),
        });
        cx.notify();
        count
    }

    #[cfg(any(windows, test))]
    pub(crate) fn sync_open_browsers_to_shared(&mut self, cx: &mut Context<Self>) {
        let mut entries: Vec<(String, Option<String>)> = self
            .browser
            .model
            .open_sessions()
            .map(|key| {
                (
                    key.to_owned(),
                    self.browser.model.tab(key).and_then(|tab| tab.url.clone()),
                )
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        if cx.has_global::<crate::state::SharedAppStore>() {
            let view_id = self.sync.view_id;
            {
                let store = cx.global_mut::<crate::state::SharedAppStore>();
                let changed = if entries.is_empty() {
                    store.open_browser_sessions.remove(&view_id).is_some()
                } else if store.open_browser_sessions.get(&view_id) != Some(&entries) {
                    store.open_browser_sessions.insert(view_id, entries);
                    true
                } else {
                    false
                };
                if changed {
                    store.bump_revision();
                }
            }
            self.shared_open_browsers = cx
                .global::<crate::state::SharedAppStore>()
                .merged_open_browser_sessions();
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn browser_profile_for_session(&self, key: &str) -> BrowserProfileSpec {
        let id = self.sidebar_state.workspace_store.effective_workspace_id(key);
        self.browser_profile_spec_for_workspace(&id)
    }

    pub(crate) fn browser_profile_spec_for_workspace(&self, workspace_id: &str) -> BrowserProfileSpec {
        let store = &self.sidebar_state.workspace_store;
        store
            .workspace_by_id(workspace_id)
            .filter(|workspace| {
                workspace.own_browser_profile && store.is_real_workspace_id(workspace_id)
            })
            .map_or(BrowserProfileSpec::Shared, |workspace| {
                BrowserProfileSpec::Workspace(workspace.name.clone())
            })
    }

    /// Ctrl+K and Settings -> Workspaces both switch a workspace's browser profile here.
    /// Returns the workspace name when the switch applied.
    pub(crate) fn set_workspace_own_browser_profile(
        &mut self,
        workspace_id: &str,
        own: bool,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.sidebar_state
            .workspace_store
            .set_workspace_own_browser_profile(workspace_id, own)?;
        #[cfg(any(windows, test))]
        self.close_workspace_browsers(workspace_id, cx);
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        self.settings_workspaces.profile_accounts.clear();
        cx.notify();
        self.sidebar_state
            .workspace_store
            .workspace_by_id(workspace_id)
            .map(|workspace| workspace.name.clone())
    }

    /// Settings -> Workspaces signs in the inspected workspace's profile, not the chat's.
    pub(crate) fn start_settings_workspace_browser_signin(
        &mut self,
        workspace_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let spec = self.browser_profile_spec_for_workspace(workspace_id);
        #[cfg(test)]
        {
            self.settings_workspaces.last_browser_signin_spec = Some(spec.clone());
        }
        #[cfg(all(windows, not(test)))]
        self.start_browser_google_signin_for(spec, Some(workspace_id.to_owned()), window, cx);
        #[cfg(not(windows))]
        {
            let _ = (spec, window);
            self.notice = Some("Browser profile sign-in is available on Windows.".into());
        }
        #[cfg(all(windows, test))]
        let _ = (spec, window);
        cx.notify();
    }

    pub(crate) fn browser_profile_workspace(
        &self,
    ) -> Option<&multibot_core::workspaces::Workspace> {
        let store = &self.sidebar_state.workspace_store;
        let id = if self.sidebar_state.active_workspace_id
            == multibot_core::workspaces::ALL_WORKSPACES_ID
        {
            let session = self.selection.selected_session.as_ref()?;
            store.effective_workspace_id(&self.session_key_for(session))
        } else {
            self.sidebar_state.active_workspace_id.clone()
        };
        store
            .workspace_by_id(&id)
            .filter(|workspace| !workspace.archived && store.is_real_workspace_id(&id))
    }

    #[cfg(any(windows, test))]
    pub(crate) fn close_workspace_browsers(
        &mut self,
        workspace_id: &str,
        cx: &mut Context<Self>,
    ) {
        let keys: Vec<_> = self
            .browser
            .model
            .open_sessions()
            .filter(|key| {
                self.sidebar_state
                    .workspace_store
                    .effective_workspace_id(key)
                    == workspace_id
            })
            .map(str::to_owned)
            .collect();
        for key in keys {
            self.browser.model.toggle(&key);
            #[cfg(windows)]
            {
                self.browser.place(&key, None);
                self.browser.stop_tab(&key);
            }
        }
        self.sync_open_browsers_to_shared(cx);
    }
}

impl MultibotView {
    #[cfg(any(windows, test))]
    fn browser_session(&self) -> Option<String> {
        (self.main_surface == crate::state::MainSurface::Chat
            && self.active_modal == crate::state::ActiveModal::None
            && !self.table_modal_state.is_open()
            && !self.computer.is_open()
            && self.chat_state.image_viewer.is_none())
        .then_some(self.selection.selected_session.as_ref())
        .flatten()
        .map(|session| self.session_key_for(session))
    }

    /// A docked pane that is open owns every clicked link. Only a closed pane, or a tab that
    /// failed to start, sends the link to the system browser.
    #[cfg(any(windows, test))]
    pub(crate) fn link_stays_in_pane(pane_open: bool, tab_failed: bool) -> bool {
        pane_open && !tab_failed
    }

    #[cfg(windows)]
    fn browser_tab_failed(&self, key: &str) -> bool {
        matches!(self.browser.tabs.get(key), Some(windows::Tab::Failed(_)))
    }

    #[cfg(all(test, not(windows)))]
    fn browser_tab_failed(&self, _key: &str) -> bool {
        false
    }

    pub(crate) fn open_web_url(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        if !crate::external_url::is_http_url(url) {
            return false;
        }
        #[cfg(any(windows, test))]
        {
            let key = self.browser_session().filter(|key| {
                Self::link_stays_in_pane(
                    self.browser.model.is_open(key),
                    self.browser_tab_failed(key),
                )
            });
            if let Some(key) = key {
                self.browser.model.set_url(&key, url.to_string());
                self.sync_open_browsers_to_shared(cx);
                #[cfg(windows)]
                if let Some(windows::Tab::Ready(_, browser, _)) = self.browser.tabs.get(&key) {
                    let cdp = browser.cdp.clone();
                    let url = url.to_string();
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    self.runtime.spawn(async move {
                        let outcome = match tokio::time::timeout(
                            std::time::Duration::from_secs(15),
                            cdp.open_url(&url),
                        )
                        .await
                        {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(error)) => Err(error.to_string()),
                            Err(_) => Err("Browser command timed out".to_string()),
                        };
                        let _ = tx.send(outcome);
                    });
                    // An external browser must never pop up over an open pane: report instead.
                    cx.spawn(async move |this, cx| {
                        let Ok(Err(error)) = rx.await else {
                            return;
                        };
                        eprintln!("Could not open docked browser link: {error}");
                        let _ = this.update(cx, |view, cx| {
                            view.notice =
                                Some("Could not open link in the docked browser pane.".into());
                            cx.notify();
                        });
                    })
                    .detach();
                }
                cx.notify();
                return true;
            }
        }
        if let Err(error) = crate::external_url::open_external_url(url) {
            self.notice = Some(format!("Could not open browser link: {error}"));
            cx.notify();
        }
        false
    }
}

#[cfg(windows)]
#[path = "browser_pane_windows.rs"]
pub(crate) mod native;

#[cfg(windows)]
pub(crate) mod windows {
    use super::{Context, MultibotView, Window, native};
    use crate::theme;
    use gpui_kit::{
        AnyElement, InteractiveElement, IntoElement, Keystroke, ParentElement, Styled, Task,
        component::{Sizable, button::Button, v_flex},
    };
    use multibot_core::browser_pane::{
        BrowserPaneRect, BrowserPaneState, BrowserProfileSpec, DEFAULT_URL,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::{
        collections::{HashMap, HashSet},
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio::sync::{mpsc, oneshot};

    pub(super) enum Tab {
        Starting(u64, native::Browser, BrowserProfileSpec),
        Ready(u64, native::Browser, BrowserProfileSpec),
        Stopping(u64),
        Failed(String),
    }

    impl Tab {
        fn generation(&self) -> Option<u64> {
            match self {
                Self::Starting(id, _, _) | Self::Ready(id, _, _) | Self::Stopping(id) => Some(*id),
                Self::Failed(_) => None,
            }
        }
    }

    #[derive(Default)]
    pub(crate) struct DesktopBrowserPane {
        pub(crate) model: BrowserPaneState,
        pub(crate) split_container_bounds: Option<gpui_kit::Bounds<gpui_kit::Pixels>>,
        pub(crate) browser_split_dragging: bool,
        pub(super) tabs: HashMap<String, Tab>,
        shortcuts: Option<native::Shortcuts>,
        clock: Option<Instant>,
        shown: Option<String>,
        pub(super) focus_on_show: Option<String>,
        pane_rect: Option<BrowserPaneRect>,
        hibernation: Option<(u64, Task<()>)>,
        generation: u64,
        capture_id: Option<u64>,
        captures: Option<Arc<tempfile::TempDir>>,
    }

    impl DesktopBrowserPane {
        /// True while the docked Browser pane is mounted on the Chat surface.
        pub(crate) fn is_open(&self) -> bool {
            self.shown.is_some()
        }

        fn start_google_signin(&mut self) -> anyhow::Result<native::SigninProcess> {
            let session = native::SigninProcess::reserve()?;
            self.cancel_split_drag();
            self.model.close_all();
            self.tabs.clear();
            self.shown = None;
            self.focus_on_show = None;
            self.hibernation = None;
            self.shortcuts = None;
            Ok(session)
        }

        fn now_ms(&self) -> u64 {
            self.clock
                .map_or(0, |clock| clock.elapsed().as_millis() as u64)
        }

        pub(super) fn place(&mut self, key: &str, rect: Option<BrowserPaneRect>) {
            if let Some(Tab::Ready(_, browser, _)) = self.tabs.get_mut(key) {
                browser.place(rect);
            }
            self.sync_shortcuts();
        }

        /// Shortcuts follow the session on screen, so placing or hiding any other tab
        /// never unregisters the pane the user is actually looking at.
        fn sync_shortcuts(&self) {
            let Some(shortcuts) = &self.shortcuts else {
                return;
            };
            let visible = self.shown.as_deref().and_then(|key| match self.tabs.get(key) {
                Some(Tab::Ready(_, browser, _)) => browser.visible_window(),
                _ => None,
            });
            shortcuts.set_visible(visible);
        }

        fn visible_window(&self, key: &str) -> Option<usize> {
            if self.shown.as_deref() != Some(key) {
                return None;
            }
            match self.tabs.get(key) {
                Some(Tab::Ready(_, browser, _)) => browser.visible_window(),
                _ => None,
            }
        }

        pub(super) fn stop_tab(&mut self, key: &str) {
            if let Some(tab) = self.tabs.get_mut(key) {
                if let Some(id) = tab.generation() {
                    *tab = Tab::Stopping(id);
                } else {
                    self.tabs.remove(key);
                }
            }
        }
    }

    pub(crate) fn parent_handle(window: &Window) -> Option<usize> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as usize),
            _ => None,
        }
    }

    impl MultibotView {
        pub(crate) fn handle_browser_command(
            &mut self,
            host: &str,
            session: &str,
            binding_id: &str,
            request_id: u64,
            command: multibot_proto::BrowserCommand,
        ) {
            let bound = self.browser.tabs.iter().find_map(|(key, tab)| {
                let (Tab::Starting(_, browser, _) | Tab::Ready(_, browser, _)) = tab else {
                    return None;
                };
                let (bound_host, bound_session, tx) = browser.bridge.as_ref()?;
                (bound_host == host
                    && bound_session == session
                    && browser.binding_id == binding_id)
                    .then(|| (key.clone(), browser.cdp.clone(), tx.clone(), browser.hwnd()))
            });
            let Some((key, controller, tx, hwnd)) = bound else {
                return;
            };
            // A background session that is driving its browser keeps the pane alive.
            let now = self.browser.now_ms();
            self.browser.model.touch_activity(&key, now);
            let binding_id = binding_id.to_owned();
            self.runtime.spawn(async move {
                let response = controller.execute(command).await;
                // Chromium shows a docked window when a CDP command activates a tab, and a
                // background session must never leave that pane over another session's chat.
                if let Some(hwnd) = hwnd {
                    native::enforce_hidden_if_unshown(hwnd);
                }
                let _ = tx.send(multibot_proto::ClientRequest::BrowserResult {
                    request_id,
                    binding_id,
                    response,
                });
            });
        }

        pub(crate) fn rebind_browsers(&mut self, host: &str) {
            let Some(tx) = self.tx_for_host(host).cloned() else {
                return;
            };
            let mut binds: Vec<(String, String)> = Vec::new();
            for (key, tab) in &self.browser.tabs {
                let (Tab::Starting(_, browser, _) | Tab::Ready(_, browser, _)) = tab else {
                    continue;
                };
                if let Some((bound_host, session, _)) = &browser.bridge {
                    if bound_host == host {
                        binds.push((key.clone(), session.clone()));
                    }
                    continue;
                }
                // Chrome started before this host connected, so bind it by its own session.
                let Some((key_host, summary)) = self.host_for_session_key(key) else {
                    continue;
                };
                if key_host == host {
                    binds.push((key.clone(), summary.id));
                }
            }
            for (key, session) in binds {
                if let Some(Tab::Starting(_, browser, _) | Tab::Ready(_, browser, _)) =
                    self.browser.tabs.get_mut(&key)
                {
                    browser.bind(host.to_owned(), session, tx.clone());
                }
            }
        }

        pub(crate) fn start_browser_google_signin(
            &mut self,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            let profile_spec = self
                .selection
                .selected_session
                .as_ref()
                .map(|session| self.browser_profile_for_session(&self.session_key_for(session)))
                .unwrap_or_else(|| {
                    self.browser_profile_workspace()
                        .map_or(BrowserProfileSpec::Shared, |workspace| {
                            self.browser_profile_spec_for_workspace(&workspace.id)
                        })
                });
            let workspace_id = self
                .selection
                .selected_session
                .as_ref()
                .map(|session| {
                    self.sidebar_state
                        .workspace_store
                        .effective_workspace_id(&self.session_key_for(session))
                })
                .or_else(|| self.browser_profile_workspace().map(|workspace| workspace.id.clone()));
            self.start_browser_google_signin_for(profile_spec, workspace_id, window, cx);
        }

        pub(crate) fn start_browser_google_signin_for(
            &mut self,
            profile_spec: BrowserProfileSpec,
            workspace_id: Option<String>,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            multibot_core::crash::record_breadcrumb("action:StartBrowserGoogleSignin");
            let session = match self.browser.start_google_signin() {
                Ok(session) => session,
                Err(error) => {
                    self.notice = Some(error.to_string());
                    cx.notify();
                    return;
                }
            };
            self.sync_open_browsers_to_shared(cx);
            self.focus_browser_composer(window, cx);
            self.notice = Some(format!(
                "Opening Google sign-in for the {} browser profile. Finish signing in, then close the Chrome window to return to docked browsing.",
                profile_spec.label()
            ));
            let (tx, rx) = oneshot::channel();
            let spawn = std::thread::Builder::new()
                .name("browser-google-signin".into())
                .spawn(move || {
                    let _ = tx.send(native::launch_google_signin(
                        session,
                        &profile_spec,
                        workspace_id,
                    ));
                });
            if let Err(error) = spawn {
                self.notice = Some(format!("Could not open Google sign-in: {error}"));
                cx.notify();
                return;
            }
            cx.spawn(async move |this, cx| {
                let result = rx.await;
                let _ = this.update(cx, |view, cx| {
                    view.notice = Some(match result {
                        Ok(Ok(())) => {
                            "Google sign-in window closed. Press Alt+A to open docked Chrome."
                                .into()
                        }
                        Ok(Err(error)) => format!("Could not complete Google sign-in: {error}"),
                        Err(_) => "Google sign-in monitor stopped unexpectedly.".into(),
                    });
                    // Chrome has written the signed-in account; Settings reads it again.
                    view.settings_workspaces.profile_accounts.clear();
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }

        pub(crate) fn toggle_browser_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            multibot_core::crash::record_breadcrumb("action:ToggleBrowserPane");
            if native::signin_active() {
                self.notice = Some(
                    "Finish signing in and close the Google sign-in Chrome window first.".into(),
                );
                cx.notify();
                return;
            }
            let Some(key) = self.browser_session() else {
                return;
            };
            self.browser.clock.get_or_insert_with(Instant::now);
            if !self.browser.model.toggle(&key) {
                self.browser.place(&key, None);
                self.browser.stop_tab(&key);
                self.focus_browser_composer(window, cx);
            }
            self.sync_open_browsers_to_shared(cx);
            cx.notify();
        }

        pub(super) fn focus_browser_composer(
            &mut self,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) {
            self.browser.focus_on_show = None;
            if let Some(parent) = parent_handle(window) {
                native::focus(parent);
            }
            self.focus_active_surface_default(window, cx);
        }

        pub(crate) fn focus_browser_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            multibot_core::crash::record_breadcrumb("action:FocusBrowserPane");
            let Some(key) = self.browser_session() else {
                return;
            };
            if parent_handle(window).is_some_and(native::has_focus) {
                self.focus_browser_composer(window, cx);
            } else if let Some(hwnd) = self.browser.visible_window(&key) {
                native::focus(hwnd);
            } else if self.browser.model.is_open(&key)
                && !matches!(self.browser.tabs.get(&key), Some(Tab::Failed(_)))
            {
                self.browser.focus_on_show = Some(key);
                cx.notify();
            } else {
                self.focus_browser_composer(window, cx);
            }
        }

        pub(crate) fn capture_browser_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let Some(key) = self.browser_session() else {
                return;
            };
            let Some(hwnd) = self.browser.visible_window(&key) else {
                return;
            };
            if self.browser.capture_id.is_some() {
                return;
            }
            let directory = match &self.browser.captures {
                Some(existing) => existing.clone(),
                None => match native::capture_directory() {
                    Ok(directory) => {
                        let directory = Arc::new(directory);
                        self.browser.captures = Some(directory.clone());
                        directory
                    }
                    Err(err) => {
                        self.notice = Some(format!("Could not save browser screenshot: {err}"));
                        cx.notify();
                        return;
                    }
                },
            };
            self.browser.generation += 1;
            let capture_id = self.browser.generation;
            self.browser.capture_id = Some(capture_id);
            let path = directory
                .path()
                .join(format!("browser-screenshot-{capture_id}.png"));
            let capture_path = path.clone();
            let generation = self.browser.tabs.get(&key).and_then(Tab::generation);
            let task = cx.background_executor().spawn(async move {
                let _directory = directory;
                native::capture(hwnd, &capture_path)
            });
            let weak = cx.entity().downgrade();
            window
                .spawn(cx, async move |cx| {
                    let result = task.await;
                    let mut staged = false;
                    let _ = cx.update(|window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.browser.capture_id = None;
                            if view.browser_session().as_deref() != Some(key.as_str())
                                || view.browser.tabs.get(&key).and_then(Tab::generation)
                                    != generation
                            {
                                return;
                            }
                            match result {
                                Ok(()) => {
                                    staged = view.stage_browser_screenshot(&path, window, cx);
                                    if staged {
                                        view.focus_browser_composer(window, cx);
                                    }
                                }
                                Err(err) => {
                                    view.notice = Some(format!(
                                        "Could not capture browser screenshot: {err}"
                                    ));
                                    cx.notify();
                                }
                            }
                        });
                    });
                    if !staged {
                        let _ = std::fs::remove_file(path);
                    }
                })
                .detach();
        }

        fn install_browser_shortcuts(
            &mut self,
            parent: usize,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) -> anyhow::Result<()> {
            if self.browser.shortcuts.is_some() {
                return Ok(());
            }
            let (tx, mut rx) = mpsc::unbounded_channel();
            self.browser.shortcuts = Some(native::Shortcuts::new(parent, tx)?);
            let weak = cx.entity().downgrade();
            window
                .spawn(cx, async move |cx| {
                    while let Some(chord) = rx.recv().await {
                        if cx
                            .update(|window, cx| {
                                let Some(entity) = weak.upgrade() else { return };
                                match chord {
                                    "alt-q" => entity.update(cx, |view, cx| {
                                        if view.browser_session().is_some() {
                                            view.focus_browser_composer(window, cx);
                                        }
                                    }),
                                    "ctrl-shift-s" => entity.update(cx, |view, cx| {
                                        view.capture_browser_pane(window, cx);
                                    }),
                                    _ => {
                                        native::focus(parent);
                                        entity
                                            .read(cx)
                                            .focus
                                            .root_focus_handle
                                            .clone()
                                            .focus(window, cx);
                                        if let Ok(key) = Keystroke::parse(chord) {
                                            window.dispatch_keystroke(key, cx);
                                        }
                                    }
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            Ok(())
        }

        fn start_browser(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
            let profile_spec = self.browser_profile_for_session(&key);
            let result = (|| {
                let parent = parent_handle(window)
                    .ok_or_else(|| anyhow::anyhow!("No Windows window handle"))?;
                self.install_browser_shortcuts(parent, window, cx)?;
                let workspace_id = self
                    .sidebar_state
                    .workspace_store
                    .effective_workspace_id(&key);
                native::Browser::launch(
                    parent,
                    self.browser.pane_rect,
                    &profile_spec,
                    Some(workspace_id),
                )
            })();
            let (mut browser, process) = match result {
                Ok(result) => result,
                Err(err) => {
                    self.browser.tabs.insert(key, Tab::Failed(err.to_string()));
                    return;
                }
            };
            let binding = self.host_for_session_key(&key).and_then(|(host, session)| {
                let tx = self.tx_for_host(&host)?.clone();
                Some((host, session.id, tx))
            });
            if let Some((host, session_id, tx)) = binding {
                browser.bind(host, session_id, tx);
            }
            self.browser.generation += 1;
            let generation = self.browser.generation;
            self.browser.tabs.insert(
                key.clone(),
                Tab::Starting(generation, browser, profile_spec),
            );
            let (ready_tx, ready_rx) = oneshot::channel();
            let (exit_tx, exit_rx) = oneshot::channel();
            let spawn = std::thread::Builder::new()
                .name("docked-browser".into())
                .spawn(move || {
                    let result = process.find_window(exit_tx);
                    let _ = ready_tx.send(result);
                });
            if let Err(err) = spawn {
                self.browser.tabs.insert(key, Tab::Failed(err.to_string()));
                return;
            }
            cx.spawn(async move |this, cx| {
                if let Ok(result) = ready_rx.await {
                    let _ = this.update(cx, |view, cx| {
                        if !matches!(view.browser.tabs.get(&key), Some(Tab::Starting(id, _, _)) if *id == generation) {
                            return;
                        }
                        let Some(Tab::Starting(_, mut browser, profile_spec)) = view.browser.tabs.remove(&key) else { return };
                        let tab = match result.and_then(|hwnd| browser.attach(hwnd)) {
                            Ok(()) => {
                                let cdp = browser.cdp.clone();
                                let nonce = browser.nonce.clone();
                                let url = view.browser.model.tab(&key)
                                    .and_then(|tab| tab.url.clone()).unwrap_or_else(|| DEFAULT_URL.into());
                                view.runtime.spawn(async move {
                                    if let Err(error) = cdp.bind_beacon_and_navigate(&nonce, &url).await {
                                        eprintln!("Could not bind docked browser: {error}");
                                    }
                                });
                                Tab::Ready(generation, browser, profile_spec)
                            },
                            Err(err) => Tab::Failed(err.to_string()),
                        };
                        view.browser.tabs.insert(key.clone(), tab);
                        if view.browser.shown.as_deref() == Some(key.as_str())
                            && let Some(rect) = view.browser.pane_rect
                        {
                            view.browser.place(&key, Some(rect));
                            let key = key.clone();
                            let timer = cx.background_executor().timer(Duration::from_millis(150));
                            cx.spawn(async move |this, cx| {
                                timer.await;
                                let _ = this.update(cx, |view, _| {
                                    if view.browser.shown.as_deref() == Some(key.as_str())
                                        && matches!(view.browser.tabs.get(&key), Some(Tab::Ready(id, _, _)) if *id == generation)
                                    {
                                        view.browser.place(&key, view.browser.pane_rect);
                                    }
                                });
                            }).detach();
                        }
                        cx.notify();
                    });
                }
                let _ = exit_rx.await;
                {
                    let _ = this.update(cx, |view, cx| {
                        let stale = match view.browser.tabs.get(&key) {
                            Some(Tab::Stopping(id)) => (*id == generation).then_some(true),
                            Some(Tab::Ready(id, _, _)) => (*id == generation).then_some(false),
                            _ => None,
                        };
                        let repaint = match stale {
                            Some(true) => {
                                view.browser.tabs.remove(&key);
                                // The pane is still open for this session, so repaint at once
                                // and let the pane relaunch it instead of going blank.
                                view.browser.model.is_open(&key)
                            }
                            Some(false) => {
                                view.browser.place(&key, None);
                                view.browser
                                    .tabs
                                    .insert(key, Tab::Failed("Chrome closed.".into()));
                                true
                            }
                            None => false,
                        };
                        if repaint {
                            cx.notify();
                        }
                    });
                }
            }).detach();
        }

        fn hibernate_browser_tabs(&mut self, cx: &mut Context<Self>) {
            let now = self.browser.now_ms();
            let working: HashSet<String> = self
                .session_inputs()
                .into_iter()
                .filter(|input| input.summary.working)
                .map(|input| input.key)
                .collect();
            let expired = self
                .browser
                .model
                .hibernate_idle_where(now, |key| working.contains(key))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let had_expired = !expired.is_empty();
            for key in expired {
                self.browser.stop_tab(&key);
            }
            if had_expired {
                self.sync_open_browsers_to_shared(cx);
            }
            let next = self.browser.model.next_hibernation_ms();
            if self
                .browser
                .hibernation
                .as_ref()
                .map(|(deadline, _)| *deadline)
                == next
            {
                return;
            }
            self.browser.hibernation = next.map(|deadline| {
                let timer = cx
                    .background_executor()
                    .timer(Duration::from_millis(deadline.saturating_sub(now)));
                let task = cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |view, cx| {
                        view.browser.hibernation.take();
                        view.hibernate_browser_tabs(cx);
                        if view.browser.tabs.is_empty() {
                            view.browser.shortcuts = None;
                        }
                    });
                });
                (deadline, task)
            });
        }

        pub(crate) fn hide_browser_pane(&mut self) {
            self.browser.cancel_split_drag();
            self.browser.focus_on_show = None;
            if let Some(key) = self.browser.shown.as_ref().cloned() {
                self.browser.place(&key, None);
            }
        }

        pub(crate) fn sync_browser_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            if self.browser.clock.is_none() {
                return;
            }
            let changed: Vec<_> = self
                .browser
                .tabs
                .iter()
                .filter_map(|(key, tab)| {
                    let (Tab::Starting(_, _, profile) | Tab::Ready(_, _, profile)) = tab else {
                        return None;
                    };
                    (*profile != self.browser_profile_for_session(key)).then(|| key.clone())
                })
                .collect();
            for key in changed {
                self.browser.place(&key, None);
                self.browser.stop_tab(&key);
            }
            let active = self
                .browser_session()
                .filter(|key| self.browser.model.is_open(key));
            if active != self.browser.shown {
                self.browser.cancel_split_drag();
                if self.browser.focus_on_show != active {
                    self.browser.focus_on_show = None;
                }
                if let Some(previous) = self.browser.shown.take() {
                    self.browser.place(&previous, None);
                }
                let now = self.browser.now_ms();
                self.browser.model.select_visible(active.as_deref(), now);
                self.browser.shown.clone_from(&active);
            }
            // A background session's CDP command can show its hidden docked window again,
            // so re-hide every tab that is not on screen. Already hidden tabs no-op.
            let hidden: Vec<_> = self
                .browser
                .tabs
                .iter()
                .filter_map(|(key, tab)| {
                    let Tab::Ready(..) = tab else {
                        return None;
                    };
                    (Some(key.as_str()) != active.as_deref()).then(|| key.clone())
                })
                .collect();
            for key in hidden {
                self.browser.place(&key, None);
            }
            self.hibernate_browser_tabs(cx);
            let Some(key) = active else {
                if self.browser.tabs.is_empty() {
                    self.browser.shortcuts = None;
                }
                return;
            };
            if !self.browser.tabs.contains_key(&key) && self.browser.pane_rect.is_some() {
                self.start_browser(key, window, cx);
            }
        }

        pub(crate) fn render_browser_pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
            let key = self.browser.shown.clone()?;
            let status = match self.browser.tabs.get(&key) {
                Some(Tab::Ready(..)) => String::new(),
                Some(Tab::Failed(error)) => format!("{error}\nAlt+A closes the pane."),
                _ => "Opening Chrome…".into(),
            };
            let weak = cx.entity().downgrade();
            Some(
                v_flex()
                    .w_full()
                    .h_full()
                    .flex_shrink_0()
                    .min_w_0()
                    .bg(theme::bg_canvas())
                    .child(
                        v_flex()
                            .w_full()
                            .h_full()
                            .min_h_0()
                            .p_2()
                            .text_sm()
                            .text_color(theme::text_muted())
                            .child(status)
                            .children(
                                matches!(self.browser.tabs.get(&key), Some(Tab::Failed(_))).then(
                                    || {
                                        Button::new("browser-reopen")
                                            .label("Reopen")
                                            .small()
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                if let Some(key) = view.browser.shown.clone() {
                                                    view.browser.tabs.remove(&key);
                                                    view.start_browser(key, window, cx);
                                                    cx.notify();
                                                }
                                            }))
                                    },
                                ),
                            ),
                    )
                    .on_children_prepainted(move |bounds, window, cx| {
                        let Some(body) = bounds.last() else { return };
                        let rect = BrowserPaneRect::from_bounds(
                            body.origin.x.as_f32(),
                            body.origin.y.as_f32(),
                            body.size.width.as_f32(),
                            body.size.height.as_f32(),
                            window.scale_factor(),
                        );
                        let _ = weak.update(cx, |view, cx| {
                            if view.browser.shown.as_deref() == Some(key.as_str()) {
                                view.browser.pane_rect = Some(rect);
                                if !view.browser.tabs.contains_key(&key) {
                                    view.start_browser(key.clone(), window, cx);
                                    cx.notify();
                                }
                                view.browser.place(&key, Some(rect));
                                if view.browser.focus_on_show.as_deref() == Some(key.as_str())
                                    && let Some(hwnd) = view.browser.visible_window(&key)
                                {
                                    view.browser.focus_on_show = None;
                                    native::focus(hwnd);
                                }
                            }
                        });
                    })
                    .id("docked-browser-pane")
                    .into_any_element(),
            )
        }
    }
}

#[cfg(windows)]
pub(crate) use windows::DesktopBrowserPane;

#[cfg(not(windows))]
impl MultibotView {
    pub(crate) fn handle_browser_command(
        &mut self,
        _host: &str,
        _session: &str,
        _binding_id: &str,
        _request_id: u64,
        _command: multibot_proto::BrowserCommand,
    ) {
    }
    pub(crate) fn rebind_browsers(&mut self, _host: &str) {}

    pub(crate) fn start_browser_google_signin(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        multibot_core::crash::record_breadcrumb("action:StartBrowserGoogleSignin");
        self.notice = Some("The docked Chrome sign-in flow requires Windows.".into());
        cx.notify();
    }

    pub(crate) fn toggle_browser_pane(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        multibot_core::crash::record_breadcrumb("action:ToggleBrowserPane");
        if self.main_surface == crate::state::MainSurface::Chat
            && self.active_modal == crate::state::ActiveModal::None
            && !self.table_modal_state.is_open()
        {
            self.notice = Some("The docked Chrome and Edge pane requires Windows.".into());
            cx.notify();
        }
    }

    pub(crate) fn focus_browser_pane(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        multibot_core::crash::record_breadcrumb("action:FocusBrowserPane");
    }
    pub(crate) fn capture_browser_pane(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}
}

#[cfg(all(test, not(windows)))]
#[derive(Default)]
pub(crate) struct DesktopBrowserPane {
    pub(crate) model: multibot_core::browser_pane::BrowserPaneState,
    pub(crate) split_container_bounds: Option<gpui_kit::Bounds<gpui_kit::Pixels>>,
    pub(crate) browser_split_dragging: bool,
}

#[cfg(all(test, not(windows)))]
impl DesktopBrowserPane {
    /// True while the docked Browser pane is mounted on the Chat surface.
    pub(crate) fn is_open(&self) -> bool {
        self.model.open_sessions().next().is_some()
    }
}

#[cfg(any(windows, test))]
impl DesktopBrowserPane {
    pub(crate) fn with_split_ratio(ratio: Option<f32>) -> Self {
        let mut pane = Self::default();
        if let Some(ratio) = ratio {
            pane.model.split_ratio = multibot_core::browser_pane::clamp_split_ratio(ratio, 0.0);
        }
        pane
    }

    fn cancel_split_drag(&mut self) {
        if self.browser_split_dragging {
            self.browser_split_dragging = false;
            #[cfg(windows)]
            native::release_mouse_capture();
        }
    }
}

#[cfg(any(windows, test))]
impl Drop for DesktopBrowserPane {
    fn drop(&mut self) {
        self.cancel_split_drag();
    }
}

#[cfg(any(windows, test))]
impl MultibotView {
    pub(crate) fn persist_browser_split(&mut self, cx: &mut Context<Self>) {
        self.settings.browser_split_ratio = Some(self.browser.model.split_ratio);
        self.sync_settings_to_shared(cx);
        if self.is_disk_persistence_enabled(cx)
            && let Err(error) = self.settings.save()
        {
            self.notice = Some(format!("Could not save browser width: {error}"));
        }
    }

    fn finish_browser_split_drag(&mut self, cx: &mut Context<Self>) {
        if self.browser.browser_split_dragging {
            self.browser.cancel_split_drag();
            self.persist_browser_split(cx);
            cx.notify();
        }
    }

    pub(crate) fn render_chat_browser_split(
        &self,
        surface: gpui_kit::AnyElement,
        pane: gpui_kit::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        use crate::theme;
        use gpui_kit::{
            AnyElement, InteractiveElement, IntoElement, MouseButton, MouseExitEvent,
            MouseMoveEvent, MouseUpEvent, ParentElement, Styled, TestSupportExt, component::h_flex,
            div, prelude::FluentBuilder, px, relative,
        };
        use multibot_core::browser_pane::{
            DEFAULT_SPLIT_RATIO, clamp_split_ratio, split_ratio_from_pointer_x,
        };

        let geometry_view = cx.entity().downgrade();
        let pointer_view = geometry_view.clone();
        let dragging = self.browser.browser_split_dragging;
        let geometry = gpui_kit::canvas(
            move |bounds, _, cx| {
                let _ = geometry_view.update(cx, |view, cx| {
                    if view.browser.split_container_bounds != Some(bounds) {
                        view.browser.split_container_bounds = Some(bounds);
                        cx.notify();
                    }
                });
            },
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let view = pointer_view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = view.update(cx, |view, cx| {
                        if !view.browser.browser_split_dragging {
                            return;
                        }
                        if event.pressed_button != Some(MouseButton::Left) {
                            view.browser.cancel_split_drag();
                            cx.notify();
                            return;
                        }
                        if let Some(bounds) = view.browser.split_container_bounds {
                            // Exclude the handle itself so both content panes retain their minimum width.
                            view.browser.model.split_ratio = split_ratio_from_pointer_x(
                                event.position.x.as_f32() + 3.0,
                                bounds.left().as_f32() + 6.0,
                                bounds.size.width.as_f32() - 6.0,
                            );
                            cx.notify();
                        }
                    });
                });
                let view = pointer_view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        let _ = view.update(cx, |view, cx| view.finish_browser_split_drag(cx));
                    }
                });
                let view = pointer_view.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = view.update(cx, |view, cx| {
                            view.browser.cancel_split_drag();
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let divider = div()
            .id("browser-split-divider")
            .test_support()
            .group("browser-split-divider")
            .w(px(6.0))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(1.0))
                    .h_full()
                    .bg(theme::border_subtle())
                    .group_hover("browser-split-divider", |el| {
                        el.w(px(2.0)).bg(theme::accent_blue())
                    })
                    .when(dragging, |el| el.w(px(2.0)).bg(theme::accent_blue())),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui_kit::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        view.browser.cancel_split_drag();
                        view.browser.model.split_ratio = DEFAULT_SPLIT_RATIO;
                        view.persist_browser_split(cx);
                    } else {
                        view.browser.browser_split_dragging = true;
                        #[cfg(windows)]
                        if let Some(parent) = windows::parent_handle(window) {
                            native::set_mouse_capture(parent);
                        }
                        #[cfg(not(windows))]
                        let _ = window;
                    }
                    cx.notify();
                }),
            );
        let ratio = self.browser.model.split_ratio;
        let pane = div()
            .h_full()
            .flex_shrink_0()
            .min_w_0()
            .w(relative(ratio))
            .when_some(self.browser.split_container_bounds, |el, bounds| {
                let width = (bounds.size.width.as_f32() - 6.0).max(0.0);
                el.w(px(width * clamp_split_ratio(ratio, width)))
            })
            .child(pane);
        let split: AnyElement = h_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id("browser-split-chat")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(surface),
            )
            .child(divider)
            .child(pane)
            .child(geometry)
            .into_any_element();
        split
    }
}

#[cfg(test)]
#[path = "browser_pane_tests.rs"]
mod tests;
