use super::*;
use multibot_core::workspaces::{SidebarLayout, SidebarRow};
use std::cell::RefCell;
use std::time::Instant;

#[derive(PartialEq)]
struct ListOrderContext {
    surface: MainSurface,
    workspace: String,
    view: WorkspaceView,
    inbox: crate::inbox::InboxOrderContext,
}

pub(crate) const LIST_REORDER_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct ListReorderState {
    context: Option<ListOrderContext>,
    pub last_sort: Option<Instant>,
    pub pending_list_resort: bool,
    pub timer: Option<Task<()>>,
    pub hydrated_hosts: HashSet<String>,
    pub sidebar_order: RefCell<Option<Vec<String>>>,
}

impl MultibotView {
    fn list_order_context(&self) -> ListOrderContext {
        ListOrderContext {
            surface: self.main_surface,
            workspace: self.sidebar_state.active_workspace_id.clone(),
            view: self.sidebar_state.active_workspace_view,
            inbox: crate::inbox::InboxOrderContext {
                lifecycle: self.inbox_state.lifecycle,
                split: self.inbox_state.active_split.clone(),
                filter_query: self.inbox_state.filter_query.clone(),
                unread_only: self.sidebar_state.unread_only,
            },
        }
    }

    pub(crate) fn sync_list_order_context(&mut self, cx: &mut Context<Self>) {
        if self.list_order.context.as_ref() != Some(&self.list_order_context()) {
            self.reset_list_order(cx);
        }
    }

    pub(crate) fn reset_list_order(&mut self, cx: &mut Context<Self>) {
        self.list_order.context = Some(self.list_order_context());
        self.list_order.last_sort = Some(cx.background_executor().now());
        self.list_order.pending_list_resort = false;
        self.list_order.timer = None;
        self.list_order.sidebar_order.replace(None);
        self.inbox_state.order.replace(None);
    }

    pub(crate) fn observe_list_event(
        &mut self,
        host: &str,
        event: &ServerEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ServerEvent::HelloAck { .. } => {
                self.list_order.hydrated_hosts.remove(host);
            }
            ServerEvent::Sessions { .. } => {
                if self.list_order.hydrated_hosts.insert(host.to_string()) {
                    self.reset_list_order(cx);
                } else {
                    self.defer_list_resort(cx);
                }
            }
            ServerEvent::SessionUpdated { .. } | ServerEvent::SessionArchived { .. } => {
                self.defer_list_resort(cx);
            }
            ServerEvent::SessionSpawned { .. } | ServerEvent::SessionForked { .. } => {
                self.reset_list_order(cx);
            }
            _ => {}
        }
    }

    pub(super) fn defer_list_resort(&mut self, cx: &mut Context<Self>) {
        let now_ms = now_unix_ms();
        let sidebar_changed = self
            .list_order
            .sidebar_order
            .borrow()
            .as_ref()
            .is_some_and(|order| *order != self.live_sidebar_layout(now_ms).flat_display_order);
        let inbox_changed = self
            .inbox_state
            .order
            .borrow()
            .as_ref()
            .is_some_and(|order| {
                order.keys
                    != self
                        .compute_inbox_rows_for(&self.inbox_state.active_split, now_ms)
                        .into_iter()
                        .map(|row| row.session_key)
                        .collect::<Vec<_>>()
            });
        if !sidebar_changed && !inbox_changed {
            self.list_order.pending_list_resort = false;
            self.list_order.timer = None;
            return;
        }
        let now = cx.background_executor().now();
        let elapsed = self.list_order.last_sort.map(|last| now - last);
        let Some(remaining) =
            elapsed.and_then(|elapsed| LIST_REORDER_COOLDOWN.checked_sub(elapsed))
        else {
            self.reset_list_order(cx);
            return;
        };
        self.list_order.pending_list_resort = true;
        if self.list_order.timer.is_some() {
            return;
        }
        let timer = cx.background_executor().timer(remaining);
        self.list_order.timer = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |view, cx| {
                if view.list_order.pending_list_resort {
                    let keys = view.inbox_row_keys();
                    let selected = keys.get(view.inbox_state.selected_index(&keys)).cloned();
                    view.reset_list_order(cx);
                    let keys = view.inbox_row_keys();
                    if let Some(index) =
                        selected.and_then(|key| keys.iter().position(|k| *k == key))
                    {
                        view.inbox_state.select_row(index, &keys);
                    }
                    view.notify_sidebar_after_typing(cx);
                }
            });
        }));
    }

    fn live_sidebar_layout(&self, now: i64) -> SidebarLayout {
        let inputs = self.navigable_session_inputs();
        let active_key = self.active_sidebar_item_key();
        self.sidebar_state
            .workspace_store
            .compute_sidebar_layout_in_scope(
                &self.sidebar_state.active_workspace_id,
                self.sidebar_state.active_workspace_view,
                &inputs,
                self.sidebar_state.unread_only,
                active_key.as_deref(),
                self.sidebar_state.frozen_frequent_order.as_deref(),
                self.settings.show_sidebar_groups,
                self.settings.all_sidebar_smart_sections_config(),
                self.sidebar_state
                    .pinned_smart_section
                    .as_ref()
                    .map(|(key, section)| (key.as_str(), *section)),
                now,
            )
    }

    pub(crate) fn sidebar_layout(&self, now: i64) -> SidebarLayout {
        let mut layout = self.live_sidebar_layout(now);
        let mut snapshot = self.list_order.sidebar_order.borrow_mut();
        if let Some(order) = snapshot.as_ref() {
            let positions: HashMap<&str, usize> = order
                .iter()
                .enumerate()
                .map(|(i, k)| (k.as_str(), i))
                .collect();
            let hold = |rows: &mut Vec<SidebarRow>| {
                rows.sort_by_key(|row| {
                    positions
                        .get(row.session_key.as_str())
                        .copied()
                        .unwrap_or(usize::MAX)
                });
            };
            hold(&mut layout.pinned_tiles);
            for group in &mut layout.groups {
                hold(&mut group.items);
            }
            hold(&mut layout.recents);
        }
        // Same order as the live layout, or `defer_list_resort` always sees a change.
        layout.flat_display_order = layout
            .pinned_tiles
            .iter()
            .chain(layout.groups.iter().flat_map(|g| &g.items))
            .chain(&layout.recents)
            .map(|r| r.session_key.clone())
            .collect();
        layout.ctrl_digit_order = layout
            .pinned_tiles
            .iter()
            .chain(
                layout
                    .groups
                    .iter()
                    .filter(|g| !g.group.collapsed)
                    .flat_map(|g| &g.items),
            )
            .chain(&layout.recents)
            .map(|r| r.session_key.clone())
            .collect();
        *snapshot = Some(layout.flat_display_order.clone());
        layout
    }
}
