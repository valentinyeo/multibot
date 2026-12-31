//! Settings -> Workspaces: one draggable order list on the left for every workspace and
//! system view (MBRU-327, MBRU-348) and a live inspector on the right for the selection.
use super::SettingsTab;
use crate::app::MultibotView;
use crate::icons::{self, lucide_icon};
use crate::palette::ReminderTarget;
use crate::state::MainSurface;
use crate::theme::{self, RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_ROW};
use gpui_kit::base::Disableable;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent,
    MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    StyleRefinement, Subscription, TestSupportExt, Window,
    component::{
        Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::workspaces::{
    ALL_WORKSPACES_ID, DEFAULT_WORKSPACE_ID, FREQUENT_SPLIT_ID, OrderedWorkspaceEntry,
    PROACTIVE_WORKSPACE_ID, STARRED_WORKSPACE_ID, SessionLifecycle, Workspace,
    is_system_workspace_id, now_unix_ms, order_entry_sidebar_target,
};
use multibot_core::browser_pane::BrowserProfileSpec;
use std::collections::HashMap;

const ROW_HEIGHT: f32 = 34.0;
const GRIP_SIZE: f32 = 14.0;
/// Tallest the row menu gets: seven actions plus the Cancel row a pending confirm adds,
/// with padding, border and a little room so it never touches the window edge.
pub(crate) const WORKSPACE_MENU_MAX_HEIGHT: f32 = 316.0;

/// The row menu opens above its row when it would not fit below and there is more
/// room above. `trigger_y` is the window y of the click that opened it.
pub(crate) fn should_open_workspace_menu_upward(trigger_y: f32, viewport_height: f32) -> bool {
    let space_below = viewport_height - trigger_y - ROW_HEIGHT * 0.5;
    let space_above = trigger_y - ROW_HEIGHT * 0.5;
    space_below < WORKSPACE_MENU_MAX_HEIGHT && space_above > space_below
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceConfirm {
    Delete,
    Dissolve,
}

pub(crate) struct SettingsWorkspacesState {
    /// The row the inspector shows. `None` falls back to the active or first workspace.
    pub(crate) selected: Option<String>,
    /// Workspace whose row action menu is open.
    pub(crate) menu_for: Option<String>,
    /// The open menu sits above its row because it would not fit below.
    pub(crate) menu_open_upward: bool,
    /// A destructive action waiting for its second click.
    pub(crate) confirm: Option<(String, WorkspaceConfirm)>,
    /// Workspace whose name `name_input` currently holds.
    name_target: Option<String>,
    pub(crate) name_input: Entity<InputState>,
    pub(crate) folder_input: Entity<InputState>,
    /// Google account signed into each browser profile, read once per Settings visit.
    pub(crate) profile_accounts: HashMap<BrowserProfileSpec, Option<String>>,
    #[cfg(test)]
    pub(crate) browser_profile_root_override: Option<std::path::PathBuf>,
    #[cfg(test)]
    pub(crate) last_browser_signin_spec: Option<BrowserProfileSpec>,
    _subscriptions: [Subscription; 2],
}

impl SettingsWorkspacesState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<MultibotView>) -> Self {
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Workspace name"));
        let folder_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add folder path…"));
        let name_sub = cx.subscribe_in(&name_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_settings_workspace_name(window, cx);
            }
        });
        let folder_sub = cx.subscribe_in(&folder_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.add_settings_workspace_folder(window, cx);
            }
        });
        Self {
            selected: None,
            menu_for: None,
            menu_open_upward: false,
            confirm: None,
            name_target: None,
            name_input,
            folder_input,
            profile_accounts: HashMap::new(),
            #[cfg(test)]
            browser_profile_root_override: None,
            #[cfg(test)]
            last_browser_signin_spec: None,
            _subscriptions: [name_sub, folder_sub],
        }
    }
}

/// Drag payload for one order row; `index` is its slot in the unified order.
#[derive(Clone)]
pub(crate) struct SettingsWorkspaceDrag {
    id: String,
    name: String,
    index: usize,
}

impl Render for SettingsWorkspaceDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(px(ROW_HEIGHT))
            .w(px(220.0))
            .px_2()
            .gap_2()
            .items_center()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_dashed()
            .border_color(theme::accent_blue())
            .opacity(0.9)
            .text_sm()
            .text_color(theme::text_primary())
            .child(lucide_icon(icons::GRIP_VERTICAL, GRIP_SIZE).text_color(theme::text_muted()))
            .child(div().min_w_0().truncate().child(self.name.clone()))
    }
}

/// A 2px blue line on the edge the dragged row will land on; the source row turns dashed.
pub(crate) fn drop_line(style: StyleRefinement, from: usize, to: usize) -> StyleRefinement {
    match from.cmp(&to) {
        std::cmp::Ordering::Greater => style.border_t_2().border_color(theme::accent_blue()),
        std::cmp::Ordering::Less => style.border_b_2().border_color(theme::accent_blue()),
        std::cmp::Ordering::Equal => style
            .border_1()
            .border_dashed()
            .border_color(theme::border_subtle()),
    }
}

fn section_divider() -> impl IntoElement {
    div()
        .flex_shrink_0()
        .h(px(1.0))
        .my_2()
        .bg(theme::border_subtle())
}

pub(super) fn card() -> gpui_kit::Div {
    v_flex()
        .gap_3()
        .p_4()
        .rounded(RADIUS_BUBBLE)
        .bg(theme::bg_surface())
        .border_1()
        .border_color(theme::border_subtle())
}

impl MultibotView {
    /// The row the inspector shows: the chosen row while it is still listed, else the
    /// active workspace, else the first workspace, else the first system view.
    pub(crate) fn settings_workspace_selection(&self) -> Option<String> {
        let store = &self.sidebar_state.workspace_store;
        let now = now_unix_ms();
        let entries = store.ordered_workspace_entries(now, true);
        let snoozed = store.snoozed_workspaces(now);
        let listed = |id: &str| {
            entries.iter().any(|e| e.id == id) || snoozed.iter().any(|w| w.id == id)
        };
        let active = &self.sidebar_state.active_workspace_id;
        match self.settings_workspaces.selected.as_deref() {
            Some(id) if listed(id) => Some(id.to_string()),
            _ if store.is_real_workspace_id(active) && listed(active.as_str()) => Some(active.clone()),
            _ => entries
                .iter()
                .find(|e| !e.system)
                .or(entries.first())
                .map(|e| e.id.clone()),
        }
    }

    pub(super) fn settings_real_selection(&self) -> Option<String> {
        self.settings_workspace_selection()
            .filter(|id| !is_system_workspace_id(id))
    }

    /// True while the inspector's Name and folder inputs are on screen.
    pub(crate) fn settings_workspace_inputs_mounted(&self) -> bool {
        self.main_surface == MainSurface::Settings
            && self.settings_tab == SettingsTab::Workspaces
            && self.settings_real_selection().is_some()
    }

    pub(crate) fn settings_workspace_input_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        let state = &self.settings_workspaces;
        state.name_input.read(cx).focus_handle(cx).is_focused(window)
            || state.folder_input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Keeps the Name input on the inspected workspace; never overwrites a draft being typed.
    pub(crate) fn sync_settings_workspace_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.settings_workspace_inputs_mounted() {
            return;
        }
        let Some(id) = self.settings_real_selection() else {
            return;
        };
        let Some(name) = self
            .sidebar_state
            .workspace_store
            .workspace_by_id(&id)
            .map(|w| w.name.clone())
        else {
            return;
        };
        let input = self.settings_workspaces.name_input.clone();
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let stale = self.settings_workspaces.name_target.as_deref() != Some(id.as_str());
        if stale || (!focused && input.read(cx).value().as_ref() != name) {
            self.settings_workspaces.name_target = Some(id);
            input.update(cx, |state, cx| state.set_value(name, window, cx));
        }
    }

    /// Commits the Name input (Enter or blur) to the workspace it was loaded for.
    pub(crate) fn commit_settings_workspace_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.settings_workspaces.name_target.clone() else {
            return;
        };
        let Some(current) = self
            .sidebar_state
            .workspace_store
            .workspace_by_id(&id)
            .filter(|w| w.is_renamable())
            .map(|w| w.name.clone())
        else {
            return;
        };
        let input = self.settings_workspaces.name_input.clone();
        let draft = input.read(cx).value().trim().to_string();
        if draft == current {
            return;
        }
        let store = &mut self.sidebar_state.workspace_store;
        let shown = match store.rename_workspace(&id, &draft) {
            Ok(()) => {
                self.notice = None;
                self.cleanup_unmounted_surface_state();
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
                self.sidebar_state
                    .workspace_store
                    .workspace_by_id(&id)
                    .map_or(draft, |w| w.name.clone())
            }
            Err(err) => {
                self.notice = Some(err.to_string());
                current
            }
        };
        if input.read(cx).value().as_ref() != shown {
            input.update(cx, |state, cx| state.set_value(shown, window, cx));
        }
        cx.notify();
    }

    /// Shows `id` in the inspector. Pending name edits land on the previous row first.
    pub(crate) fn select_settings_workspace(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_workspaces.selected.as_deref() != Some(id.as_str()) {
            self.commit_settings_workspace_name(window, cx);
            self.settings_workspaces.confirm = None;
        }
        self.settings_workspaces.menu_for = None;
        self.settings_workspaces.selected = Some(id.clone());
        if let Some(name) = self
            .sidebar_state
            .workspace_store
            .workspace_by_id(&id)
            .filter(|w| w.is_renamable())
            .map(|w| w.name.clone())
        {
            self.settings_workspaces.name_target = Some(id);
            self.settings_workspaces
                .name_input
                .update(cx, |state, cx| state.set_value(name, window, cx));
        }
        window.focus(&self.focus.settings_focus_handle, cx);
        cx.notify();
    }

    fn open_settings_workspace_menu(
        &mut self,
        id: String,
        trigger_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_settings_workspace(id.clone(), window, cx);
        let viewport_height: f32 = window.viewport_size().height.into();
        self.settings_workspaces.menu_for = Some(id);
        self.settings_workspaces.menu_open_upward =
            should_open_workspace_menu_upward(trigger_y, viewport_height);
        cx.notify();
    }

    fn focus_settings_workspace_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_workspaces.name_input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        cx.notify();
    }

    /// `New workspace`: creates one, selects it and puts the cursor in its Name field.
    pub(crate) fn create_settings_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_settings_workspace_name(window, cx);
        let next_num = self.sidebar_state.workspace_store.workspaces.len() + 1;
        match self
            .sidebar_state
            .workspace_store
            .create_workspace(&format!("Workspace {next_num}"), None)
        {
            Ok(ws) => {
                self.persist_workspace_store_if_enabled();
                self.sync_workspace_to_shared(cx);
                self.select_settings_workspace(ws.id, window, cx);
                self.focus_settings_workspace_name(window, cx);
            }
            Err(err) => {
                self.notice = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// Opens the workspace or system view in the sidebar and leaves Settings.
    fn open_settings_workspace(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_settings_workspace_name(window, cx);
        self.settings_workspaces.menu_for = None;
        self.settings_workspaces.confirm = None;
        let (scope, view) = order_entry_sidebar_target(&id);
        self.switch_to_workspace_and_select(scope.to_string(), view, cx);
        self.set_main_surface(MainSurface::Chat);
        self.focus_active_surface_default(window, cx);
        cx.notify();
    }

    fn add_settings_workspace_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.settings_real_selection() else {
            return;
        };
        let input = self.settings_workspaces.folder_input.clone();
        let path = input.read(cx).value().trim().to_string();
        if path.is_empty() {
            return;
        }
        match self
            .sidebar_state
            .workspace_store
            .add_workspace_folder(&id, None, &path)
        {
            Ok(added) => {
                input.update(cx, |state, cx| state.set_value("", window, cx));
                if added {
                    self.workspace_folders_changed(cx);
                }
            }
            Err(err) => self.notice = Some(format!("Could not attach folder: {err}")),
        }
        cx.notify();
    }

    fn remove_settings_workspace_folder(&mut self, id: &str, index: usize, cx: &mut Context<Self>) {
        let store = &mut self.sidebar_state.workspace_store;
        let Some(folder) = store
            .workspace_by_id(id)
            .and_then(|w| w.folders.get(index))
            .cloned()
        else {
            return;
        };
        if store.remove_workspace_folder(id, folder.host.as_deref(), &folder.path) {
            self.workspace_folders_changed(cx);
        }
    }

    fn archive_settings_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings_workspaces.menu_for = None;
        self.settings_workspaces.confirm = None;
        self.archive_workspace_by_id(id, cx);
        cx.notify();
    }

    /// Opens the Hibernate picker for the workspace: Until I wake it and Stay hidden first.
    fn hibernate_settings_workspace(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_settings_workspace_name(window, cx);
        self.settings_workspaces.menu_for = None;
        self.settings_workspaces.confirm = None;
        self.open_reminder_picker(ReminderTarget::Workspace(id), window, cx);
    }

    fn wake_settings_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings_workspaces.menu_for = None;
        self.settings_workspaces.confirm = None;
        self.wake_workspace_by_id(id, cx);
    }

    fn settings_workspace_hibernated(&self, id: &str) -> bool {
        self.sidebar_state
            .workspace_store
            .workspace_by_id(id)
            .is_some_and(|w| w.is_snoozed_at(now_unix_ms()))
    }

    fn restore_settings_workspace(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.restore_workspace_by_id(&id, cx) {
            self.select_settings_workspace(id, window, cx);
        }
    }

    /// Dissolve and Delete need a second click on the same workspace.
    fn confirm_settings_workspace(
        &mut self,
        id: String,
        action: WorkspaceConfirm,
        cx: &mut Context<Self>,
    ) {
        let confirmed = self
            .settings_workspaces
            .confirm
            .as_ref()
            .is_some_and(|(pending, kind)| *pending == id && *kind == action);
        if !confirmed {
            self.settings_workspaces.confirm = Some((id, action));
            cx.notify();
            return;
        }
        self.settings_workspaces.confirm = None;
        self.settings_workspaces.menu_for = None;
        match action {
            WorkspaceConfirm::Delete => {
                self.delete_workspace_by_id(&id, cx);
            }
            WorkspaceConfirm::Dissolve => self.dissolve_workspace(&id, cx),
        }
        cx.notify();
    }

    fn cancel_settings_workspace_confirm(&mut self, cx: &mut Context<Self>) {
        self.settings_workspaces.confirm = None;
        cx.notify();
    }

    fn settings_workspace_pending(&self, id: &str, action: WorkspaceConfirm) -> bool {
        self.settings_workspaces
            .confirm
            .as_ref()
            .is_some_and(|(pending, kind)| pending == id && *kind == action)
    }

    /// `Alt+Up` / `Alt+Down` moves the selected workspace while Settings -> Workspaces has focus.
    pub(crate) fn handle_settings_workspaces_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mods = ev.keystroke.modifiers;
        if self.settings_tab != SettingsTab::Workspaces
            || !mods.alt
            || mods.control
            || mods.shift
            || mods.platform
            || self.settings_workspace_input_focused(window, cx)
        {
            return false;
        }
        let delta = match ev.keystroke.key.as_str() {
            "up" => -1,
            "down" => 1,
            _ => return false,
        };
        let Some(id) = self.settings_workspace_selection() else {
            return false;
        };
        self.move_ordered_workspace_by(&id, delta, cx);
        true
    }

    /// `Turn off` / `Turn on` for a system view.
    pub(crate) fn toggle_settings_system_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        let now = now_unix_ms();
        let store = &mut self.sidebar_state.workspace_store;
        let Some(enabled) = store
            .ordered_workspace_entries(now, true)
            .into_iter()
            .find(|e| e.id == id)
            .map(|e| e.enabled)
        else {
            return;
        };
        if !store.set_system_workspace_enabled(id, !enabled, now) {
            return;
        }
        if enabled {
            self.leave_hidden_workspace_views(now, cx);
        }
        self.persist_workspace_store_if_enabled();
        self.sync_workspace_to_shared(cx);
        cx.notify();
    }

    /// After a view turns off, the Inbox and the sidebar move off it to the first view
    /// still on.
    fn leave_hidden_workspace_views(&mut self, now: i64, cx: &mut Context<Self>) {
        let splits = self.inbox_visible_splits(now);
        self.inbox_state.normalize_active_split(&splits);
        let store = &self.sidebar_state.workspace_store;
        let current = (
            self.sidebar_state.active_workspace_id.as_str(),
            self.sidebar_state.active_workspace_view,
        );
        let hidden = store
            .ordered_workspace_entries(now, true)
            .iter()
            .any(|e| !e.enabled && e.sidebar_target() == current);
        if !hidden {
            return;
        }
        let Some((scope, view)) = store
            .ordered_workspace_entries(now, false)
            .first()
            .map(|e| {
                let (scope, view) = e.sidebar_target();
                (scope.to_string(), view)
            })
        else {
            return;
        };
        self.switch_to_workspace_and_select(scope, view, cx);
    }

    /// Counts the chats each workspace's sidebar shows: Active chats in an awake workspace.
    pub(crate) fn settings_workspace_session_counts(&self) -> HashMap<String, usize> {
        let store = &self.sidebar_state.workspace_store;
        let now = now_unix_ms();
        let mut counts = HashMap::new();
        for input in self.navigable_session_inputs() {
            if store.session_lifecycle(&input.key, input.summary, now) != SessionLifecycle::Active {
                continue;
            }
            let workspace_id = store.effective_workspace_id(&input.key);
            if store
                .workspace_by_id(&workspace_id)
                .is_some_and(|ws| ws.is_snoozed_at(now))
            {
                continue;
            }
            *counts.entry(workspace_id).or_insert(0) += 1;
        }
        counts
    }

    fn render_settings_workspace_favicon(&self, ws: &Workspace, size: f32) -> AnyElement {
        ws.favicon
            .as_deref()
            .and_then(|name| self.render_favicon_file(name, &ws.id, "settings-ws", size))
            .unwrap_or_else(|| {
                lucide_icon(icons::FOLDER, size)
                    .text_color(theme::text_muted())
                    .into_any_element()
            })
    }

    fn render_settings_entry_icon(&self, entry: &OrderedWorkspaceEntry, size: f32) -> AnyElement {
        let icon = match entry.id.as_str() {
            FREQUENT_SPLIT_ID => icons::ACTIVITY,
            ALL_WORKSPACES_ID => icons::INBOX,
            STARRED_WORKSPACE_ID => icons::BOOKMARK,
            PROACTIVE_WORKSPACE_ID => icons::CLOCK,
            DEFAULT_WORKSPACE_ID => icons::FOLDER,
            id => {
                if let Some(ws) = self.sidebar_state.workspace_store.workspace_by_id(id) {
                    return self.render_settings_workspace_favicon(ws, size);
                }
                icons::FOLDER
            }
        };
        lucide_icon(icon, size)
            .text_color(theme::text_muted())
            .into_any_element()
    }

    /// Header for `New workspace`, placed on the pane's subtitle row.
    pub(crate) fn render_settings_new_workspace_button(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Button::new("settings-new-workspace")
            .small()
            .primary()
            .rounded(RADIUS_CHIP)
            .icon(lucide_icon(icons::PLUS, 14.0))
            .label("New workspace")
            .tooltip("Create a workspace and name it here")
            .on_click(cx.listener(|this, _, window, cx| {
                this.create_settings_workspace(window, cx);
            }))
    }

    /// The Workspaces pane body: order list and inspector, each scrolling on its own.
    pub(crate) fn render_settings_workspaces(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selection = self.settings_workspace_selection();
        let counts = self.settings_workspace_session_counts();
        v_flex()
            .id("settings-workspaces")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .px_5()
            .pb_5()
            .gap_3()
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .gap_4()
                    .child(self.render_settings_workspace_list(selection.as_deref(), &counts, cx))
                    .child(self.render_settings_workspace_inspector(selection.as_deref(), cx)),
            )
            .when_some(self.notice.clone(), |el, note| {
                el.child(
                    div()
                        .id("settings-workspaces-notice")
                        .test_support()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .child(note),
                )
            })
    }

    fn render_settings_workspace_list(
        &self,
        selection: Option<&str>,
        counts: &HashMap<String, usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = &self.sidebar_state.workspace_store;
        let now = now_unix_ms();
        let entries = store.ordered_workspace_entries(now, true);
        let snoozed = store.snoozed_workspaces(now);
        let archived = store.archived_workspaces();
        let mut list = v_flex()
            .id("settings-ws-list")
            .test_support()
            .w(px(240.0))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .pr_1()
            .gap_0p5()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .justify_between()
                    .items_center()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .child(
                        div()
                            .text_color(theme::text_secondary())
                            .child("Order (Splits & Sidebar)"),
                    )
                    .child(
                        div()
                            .id("settings-ws-count")
                            .test_support()
                            .text_color(theme::text_muted())
                            .child(store.real_workspaces().len().to_string()),
                    ),
            );
        let count_for = |id: &str| counts.get(id).copied().unwrap_or(0);
        for (index, entry) in entries.iter().enumerate() {
            // Every system view but `General` overlaps the workspaces, so it shows no count.
            let count = (!entry.system || entry.id == DEFAULT_WORKSPACE_ID)
                .then(|| count_for(&entry.id));
            list = list.child(self.render_settings_workspace_row(
                Some(index),
                entry,
                count,
                (!entry.enabled).then_some("Off"),
                selection == Some(entry.id.as_str()),
                cx,
            ));
        }
        // Hibernated workspaces sit outside the order until they wake.
        for ws in snoozed {
            let entry = OrderedWorkspaceEntry {
                id: ws.id.clone(),
                name: ws.name.clone(),
                system: false,
                enabled: true,
            };
            list = list.child(self.render_settings_workspace_row(
                None,
                &entry,
                Some(count_for(&ws.id)),
                Some("Hibernated"),
                selection == Some(ws.id.as_str()),
                cx,
            ));
        }
        if !archived.is_empty() {
            list = list.child(section_divider()).child(
                h_flex()
                    .flex_shrink_0()
                    .justify_between()
                    .items_center()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .child(div().text_color(theme::text_secondary()).child("Archived"))
                    .child(
                        div()
                            .id("settings-ws-archived-count")
                            .test_support()
                            .text_color(theme::text_muted())
                            .child(archived.len().to_string()),
                    ),
            );
            for ws in archived {
                let id = ws.id.clone();
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("settings-ws-archived-{id}")))
                        .test_support()
                        .flex_shrink_0()
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .gap_2()
                        .items_center()
                        .child(div().w(px(GRIP_SIZE)).flex_shrink_0())
                        .child(self.render_settings_workspace_favicon(ws, 16.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(theme::text_secondary())
                                .child(ws.name.clone()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("settings-ws-restore-{id}")))
                                .xsmall()
                                .rounded(RADIUS_CHIP)
                                .custom(
                                    ButtonCustomVariant::new(cx)
                                        .color(theme::control_bg())
                                        .foreground(theme::accent_blue())
                                        .hover(theme::control_hover())
                                        .active(theme::bg_active_row()),
                                )
                                .label("Restore")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.restore_settings_workspace(id.clone(), window, cx);
                                })),
                        ),
                );
            }
        }
        list
    }

    /// One order row. `index` is its drag slot in the unified order (`None` for a snoozed
    /// workspace). System views get no action menu; a view that is off is dimmed and tagged.
    fn render_settings_workspace_row(
        &self,
        index: Option<usize>,
        entry: &OrderedWorkspaceEntry,
        count: Option<usize>,
        tag: Option<&'static str>,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = entry.id.clone();
        let system = entry.system;
        let menu_open = !system && self.settings_workspaces.menu_for.as_deref() == Some(id.as_str());
        let (select_id, menu_id, right_id) = (id.clone(), id.clone(), id.clone());
        h_flex()
            .id(SharedString::from(format!("settings-ws-row-{id}")))
            .test_support()
            .relative()
            .flex_shrink_0()
            .h(px(ROW_HEIGHT))
            .pl_2()
            .pr_1()
            .gap_2()
            .items_center()
            .rounded(RADIUS_ROW)
            .cursor_pointer()
            .map(|el| {
                if selected {
                    el.bg(theme::bg_active_row())
                } else {
                    el.hover(|s| s.bg(theme::bg_hover()))
                }
            })
            .child(match index {
                Some(_) => lucide_icon(icons::GRIP_VERTICAL, GRIP_SIZE)
                    .text_color(theme::text_muted())
                    .into_any_element(),
                None => div().w(px(GRIP_SIZE)).flex_shrink_0().into_any_element(),
            })
            .child(self.render_settings_entry_icon(entry, 16.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(if entry.enabled {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    })
                    .child(entry.name.clone()),
            )
            .when_some(tag, |el, tag| {
                el.child(
                    div()
                        .id(SharedString::from(format!("settings-ws-tag-{id}")))
                        .test_support()
                        .flex_shrink_0()
                        .px_2()
                        .rounded(RADIUS_CHIP)
                        .bg(theme::chip_bg())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(tag),
                )
            })
            .when_some(count, |el, count| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(count.to_string()),
                )
            })
            .when(!system, |el| {
                el.child(
                    Button::new(SharedString::from(format!("settings-ws-more-{id}")))
                        .ghost()
                        .xsmall()
                        .rounded(RADIUS_CHIP)
                        .icon(lucide_icon(icons::MORE_VERTICAL, 14.0))
                        .accessibility_label("Workspace actions")
                        .tooltip("Workspace actions")
                        .on_click(cx.listener(
                            move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                                let y: f32 = ev.position().y.into();
                                this.open_settings_workspace_menu(menu_id.clone(), y, window, cx);
                                cx.stop_propagation();
                            },
                        )),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                        let y: f32 = ev.position.y.into();
                        this.open_settings_workspace_menu(right_id.clone(), y, window, cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_settings_workspace(select_id.clone(), window, cx);
            }))
            // GPUI starts a drag only after the pointer moves more than 2px and then
            // suppresses the click, so a plain click still selects the row.
            .when_some(index, |el, index| {
                el.on_drag(
                    SettingsWorkspaceDrag {
                        id: id.clone(),
                        name: entry.name.clone(),
                        index,
                    },
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
                .drag_over::<SettingsWorkspaceDrag>(move |style, drag, _, _| {
                    drop_line(style, drag.index, index)
                })
                .on_drop(cx.listener(move |this, drag: &SettingsWorkspaceDrag, _, cx| {
                    this.move_ordered_workspace_to(&drag.id, index, cx);
                }))
            })
            .when(menu_open, |el| {
                el.child(gpui_kit::deferred(self.render_settings_workspace_menu(&id, cx)))
            })
    }

    fn render_settings_workspace_menu(&self, id: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |suffix: &str, label: &'static str, icon: &'static [u8], danger: bool| {
            let color = if danger {
                theme::danger_text()
            } else {
                theme::text_primary()
            };
            h_flex()
                .id(SharedString::from(format!("settings-ws-menu-{suffix}")))
                .test_support()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded(RADIUS_ROW)
                .cursor_pointer()
                .hover(|s| s.bg(theme::bg_hover()))
                .text_sm()
                .text_color(color)
                .child(lucide_icon(icon, 14.0).text_color(if danger {
                    theme::danger_text()
                } else {
                    theme::text_muted()
                }))
                .child(label)
        };
        let id = id.to_string();
        let (open_id, rename_id, icon_id, archive_id, sleep_id) =
            (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        let hibernated = self.settings_workspace_hibernated(&id);
        let mut menu = v_flex()
            .id("settings-ws-menu-popover")
            .test_support()
            .absolute()
            .map(|el| {
                if self.settings_workspaces.menu_open_upward {
                    el.bottom(px(ROW_HEIGHT))
                } else {
                    el.top(px(ROW_HEIGHT))
                }
            })
            .right_0()
            .w(px(208.0))
            .p_1p5()
            .gap_0p5()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.settings_workspaces.menu_for = None;
                cx.notify();
            }))
            .child(
                item("open", "Open", icons::EXTERNAL_LINK, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_settings_workspace(open_id.clone(), window, cx);
                    },
                )),
            )
            .child(
                item("rename", "Rename", icons::PENCIL, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.select_settings_workspace(rename_id.clone(), window, cx);
                        this.focus_settings_workspace_name(window, cx);
                    },
                )),
            )
            .child(
                item("upload-icon", "Upload icon", icons::UPLOAD, false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.settings_workspaces.menu_for = None;
                        this.prompt_favicon_file(icon_id.clone(), true, cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                item("archive", "Archive", icons::ARCHIVE, false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.archive_settings_workspace(&archive_id, cx);
                    },
                )),
            )
            .child(if hibernated {
                item("wake", "Wake", icons::BELL, false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.wake_settings_workspace(&sleep_id, cx);
                    },
                ))
            } else {
                item("hibernate", "Hibernate", icons::CLOCK, false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.hibernate_settings_workspace(sleep_id.clone(), window, cx);
                    },
                ))
            });
        for (action, suffix, label, confirm_label, icon) in [
            (
                WorkspaceConfirm::Dissolve,
                "dissolve",
                "Dissolve sessions",
                "Confirm dissolve",
                icons::SQUARE,
            ),
            (
                WorkspaceConfirm::Delete,
                "delete",
                "Delete workspace",
                "Confirm delete",
                icons::TRASH_2,
            ),
        ] {
            let pending = self.settings_workspace_pending(&id, action);
            let target = id.clone();
            let item_suffix = if pending {
                format!("{suffix}-confirm")
            } else {
                suffix.to_string()
            };
            menu = menu.child(
                item(
                    &item_suffix,
                    if pending { confirm_label } else { label },
                    icon,
                    action == WorkspaceConfirm::Delete || pending,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.confirm_settings_workspace(target.clone(), action, cx);
                })),
            );
            if pending {
                menu = menu.child(
                    item(&format!("{suffix}-cancel"), "Cancel", icons::X, false).on_click(
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.cancel_settings_workspace_confirm(cx);
                        }),
                    ),
                );
            }
        }
        menu
    }

    fn render_settings_workspace_inspector(
        &self,
        selection: Option<&str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let inspector = v_flex()
            .id("settings-ws-inspector")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .gap_4();
        let store = &self.sidebar_state.workspace_store;
        let Some(id) = selection else {
            return inspector.child(
                card().child(
                    div()
                        .text_sm()
                        .text_color(theme::text_secondary())
                        .child("No workspaces yet. Use New workspace to add one."),
                ),
            );
        };
        if is_system_workspace_id(id) {
            return inspector.child(self.render_settings_system_workspace_card(id, cx));
        }
        let Some(ws) = store.workspace_by_id(id) else {
            return inspector;
        };
        inspector
            .child(self.render_settings_workspace_identity(ws, cx))
            .child(self.render_settings_workspace_folders(ws, cx))
            .child(self.render_settings_workspace_browser_profile(ws, cx))
            .child(self.render_settings_workspace_actions(&ws.id, cx))
    }

    /// A system view such as `Frequent` or `Proactive`: what the view shows, `Open`, and
    /// `Turn off` / `Turn on`. The last view still on cannot be turned off.
    fn render_settings_system_workspace_card(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.sidebar_state.workspace_store;
        let now = now_unix_ms();
        let Some(entry) = store
            .ordered_workspace_entries(now, true)
            .into_iter()
            .find(|e| e.id == id)
        else {
            return div().into_any_element();
        };
        let last_on = entry.enabled && store.is_last_enabled_workspace_entry(id, now);
        let about = match id {
            FREQUENT_SPLIT_ID => "Chats you visit most often.",
            ALL_WORKSPACES_ID => "Every active chat across workspaces.",
            STARRED_WORKSPACE_ID => "Chats you starred with Alt+S.",
            PROACTIVE_WORKSPACE_ID => "Chats with proactive mode on.",
            _ => "The catch-all for chats no workspace claims.",
        };
        let state = if entry.enabled {
            "Shown in the Inbox splits and the workspace switcher. It can't be renamed, archived or deleted."
        } else {
            "Off: hidden from the Inbox splits and the workspace switcher."
        };
        let toggle_id = entry.id.clone();
        card()
            .id(if id == DEFAULT_WORKSPACE_ID {
                "settings-ws-general-card"
            } else {
                "settings-ws-system-card"
            })
            .test_support()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(if entry.enabled {
                                theme::text_primary()
                            } else {
                                theme::text_muted()
                            })
                            .child(entry.name.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("settings-ws-system-toggle")
                                    .small()
                                    .rounded(RADIUS_CHIP)
                                    .label(if entry.enabled { "Turn off" } else { "Turn on" })
                                    .disabled(last_on)
                                    .when(last_on, |b| b.tooltip("Keep at least one view on"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_settings_system_workspace(&toggle_id, cx);
                                    })),
                            )
                            .child(self.render_settings_workspace_open_button(id, entry.enabled, cx)),
                    ),
            )
            .child(div().text_xs().text_color(theme::text_secondary()).child(about))
            .child(div().text_xs().text_color(theme::text_muted()).child(state))
            .into_any_element()
    }

    fn render_settings_workspace_open_button(
        &self,
        id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = id.to_string();
        Button::new("settings-ws-open")
            .small()
            .rounded(RADIUS_CHIP)
            .label("Open")
            .disabled(!enabled)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_settings_workspace(id.clone(), window, cx);
            }))
    }

    fn render_settings_workspace_identity(
        &self,
        ws: &Workspace,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let favicon = ws
            .favicon
            .as_deref()
            .and_then(|name| Some((name, self.sidebar_state.favicon_paths.get(name)?.clone())));
        let backed = favicon
            .as_ref()
            .is_some_and(|(name, _)| self.favicon_needs_day_backing(name));
        let tile = div()
            .id("settings-ws-icon-tile")
            .test_support()
            .size(px(40.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(RADIUS_ROW)
            .border_1()
            .border_color(theme::border_subtle())
            .bg(if backed {
                theme::favicon_backing_tile()
            } else {
                theme::control_bg()
            })
            .child(match favicon {
                Some((_, path)) => gpui_kit::img(path)
                    .size(px(24.0))
                    .rounded(px(4.0))
                    .into_any_element(),
                None => lucide_icon(icons::FOLDER, 20.0)
                    .text_color(theme::text_muted())
                    .into_any_element(),
            });
        let (upload_id, clear_id) = (ws.id.clone(), ws.id.clone());
        card()
            .id("settings-ws-identity")
            .test_support()
            .child(
                div()
                    .text_sm()
                    .text_color(theme::text_primary())
                    .child("Workspace name & default icon"),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(tile)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.settings_workspaces.name_input).id("settings-ws-name")),
                    )
                    .child(self.render_settings_workspace_open_button(&ws.id, true, cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child("Default icon applies to all sessions without an override."),
                    )
                    .child(
                        Button::new("settings-ws-upload-icon")
                            .small()
                            .rounded(RADIUS_CHIP)
                            .label("Upload icon")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.prompt_favicon_file(upload_id.clone(), true, cx);
                            })),
                    )
                    .child(
                        Button::new("settings-ws-clear-icon")
                            .small()
                            .ghost()
                            .rounded(RADIUS_CHIP)
                            .label("Clear")
                            .disabled(ws.favicon.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.clear_workspace_favicon(&clear_id, cx);
                            })),
                    ),
            )
    }

    fn render_settings_workspace_folders(
        &self,
        ws: &Workspace,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut folders = card()
            .id("settings-ws-folders")
            .test_support()
            .child(
                div()
                    .text_sm()
                    .text_color(theme::text_primary())
                    .child(format!("Auto-routed directories ({})", ws.folders.len())),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child("Sessions started inside these folders join this workspace."),
            );
        for (index, folder) in ws.folders.iter().enumerate() {
            let label = match &folder.host {
                Some(host) => format!("{host}:{}", folder.path),
                None => folder.path.clone(),
            };
            let id = ws.id.clone();
            folders = folders.child(
                h_flex()
                    .id(SharedString::from(format!("settings-ws-folder-{index}")))
                    .test_support()
                    .h(px(32.0))
                    .pl_3()
                    .pr_1()
                    .gap_2()
                    .items_center()
                    .rounded(RADIUS_ROW)
                    .bg(theme::code_inline_bg())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("monospace")
                            .text_xs()
                            .text_color(theme::code_inline_text())
                            .child(label),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "settings-ws-folder-remove-{index}"
                        )))
                        .ghost()
                        .xsmall()
                        .rounded(RADIUS_CHIP)
                        .icon(lucide_icon(icons::X, 12.0))
                        .accessibility_label("Remove folder")
                        .tooltip("Remove folder")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_settings_workspace_folder(&id, index, cx);
                        })),
                    ),
            );
        }
        folders.child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.settings_workspaces.folder_input).id("settings-ws-folder-input")),
                )
                .child(
                    Button::new("settings-ws-add-folder")
                        .small()
                        .rounded(RADIUS_CHIP)
                        .label("Add folder")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_settings_workspace_folder(window, cx);
                        })),
                ),
        )
    }

    fn render_settings_workspace_actions(&self, id: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = |button: Button, cx: &mut Context<Self>| {
            button
                .small()
                .rounded(RADIUS_CHIP)
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(theme::error_strip_bg())
                        .foreground(theme::danger_text())
                        .hover(theme::error_strip_border())
                        .active(theme::error_strip_border()),
                )
                .border_1()
                .border_color(theme::error_strip_border())
        };
        let confirm_pair = |this: &Self,
                            action: WorkspaceConfirm,
                            suffix: &str,
                            label: &'static str,
                            confirm_label: &'static str,
                            cx: &mut Context<Self>|
         -> AnyElement {
            let target = id.to_string();
            if !this.settings_workspace_pending(id, action) {
                let button = Button::new(SharedString::from(format!("settings-ws-{suffix}")));
                let button = if action == WorkspaceConfirm::Delete {
                    danger(button, cx)
                } else {
                    button.small().rounded(RADIUS_CHIP)
                };
                return button
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_settings_workspace(target.clone(), action, cx);
                    }))
                    .into_any_element();
            }
            h_flex()
                .gap_2()
                .child(
                    danger(
                        Button::new(SharedString::from(format!("settings-ws-{suffix}-confirm"))),
                        cx,
                    )
                    .label(confirm_label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_settings_workspace(target.clone(), action, cx);
                    })),
                )
                .child(
                    Button::new(SharedString::from(format!("settings-ws-{suffix}-cancel")))
                        .small()
                        .ghost()
                        .rounded(RADIUS_CHIP)
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_settings_workspace_confirm(cx);
                        })),
                )
                .into_any_element()
        };
        let archive_id = id.to_string();
        let sleep_id = id.to_string();
        let sleep = if self.settings_workspace_hibernated(id) {
            Button::new("settings-ws-wake")
                .small()
                .rounded(RADIUS_CHIP)
                .label("Wake")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.wake_settings_workspace(&sleep_id, cx);
                }))
        } else {
            Button::new("settings-ws-hibernate")
                .small()
                .rounded(RADIUS_CHIP)
                .label("Hibernate")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.hibernate_settings_workspace(sleep_id.clone(), window, cx);
                }))
        };
        h_flex()
            .id("settings-ws-actions")
            .test_support()
            .flex_wrap()
            .gap_2()
            .items_center()
            .pt_3()
            .border_t_1()
            .border_color(theme::border_subtle())
            .child(
                Button::new("settings-ws-archive")
                    .small()
                    .rounded(RADIUS_CHIP)
                    .label("Archive")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.archive_settings_workspace(&archive_id, cx);
                    })),
            )
            .child(sleep)
            .child(confirm_pair(
                self,
                WorkspaceConfirm::Dissolve,
                "dissolve",
                "Dissolve sessions",
                "Confirm dissolve",
                cx,
            ))
            .child(div().flex_1())
            .child(confirm_pair(
                self,
                WorkspaceConfirm::Delete,
                "delete",
                "Delete workspace",
                "Confirm delete",
                cx,
            ))
    }
}
