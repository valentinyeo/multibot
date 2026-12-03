use crate::app::{CloseOverlay, InboxNextSplit, InboxPrevSplit, MultibotView};
use crate::icons::{self, lucide_icon};
use crate::sidebar::{InlineRenameState, RenameKeyOutcome, session_subtitle};
use crate::state::{ActiveModal, MainSurface};
use crate::theme::{self, RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_ROW};
use gpui_kit::{
    Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    MouseButton, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
    TestSupportExt, Window,
    base::TestTextExt,
    component::{h_flex, v_flex},
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::workspaces::{
    InboxRow, InboxSplit, ReorderDirection, SessionLifecycle, now_unix_ms,
};
use std::cell::RefCell;
use std::collections::HashSet;

const DOUBLE_G_WINDOW_MS: i64 = 600;

const INBOX_LEAD_PADDING: f32 = 20.0;
const INBOX_ROW_HEIGHT: f32 = 38.0;
const INBOX_TIMESTAMP_COLUMN: f32 = 40.0;
const INBOX_HIBERNATED_TIMESTAMP_COLUMN: f32 = 160.0;
// Every title takes the same width, so every inline preview starts on one gridline.
const INBOX_TITLE_COLUMN: f32 = 180.0;
const INBOX_BOOKMARK_COLUMN: f32 = 14.0;
const INBOX_DOT_COLUMN: f32 = 7.0;

// The rows column is centered at `INBOX_CONTENT_MAX_WIDTH` with `INBOX_CONTENT_PADDING`
// on each side.
const INBOX_CONTENT_MAX_WIDTH: f32 = 1240.0;
const INBOX_CONTENT_PADDING: f32 = 20.0;

// The scope dropdown floats in the panel's top-right corner, outside the split bar.
const INBOX_SCOPE_WIDTH: f32 = 160.0;
const INBOX_SCOPE_GAP: f32 = 12.0;
const INBOX_SCOPE_MARGIN: f32 = 20.0;
const INBOX_SCOPE_SLOT: f32 = INBOX_SCOPE_GAP + INBOX_SCOPE_WIDTH + INBOX_SCOPE_MARGIN;
// Header flex basis that keeps the splits on the rows' leading edge: a zero-basis spacer
// and this holder share the free space equally, so the spacer always equals the centered
// rows gutter, and the holder ends where the scope slot begins.
const INBOX_SPLITS_BASIS: f32 = INBOX_CONTENT_MAX_WIDTH - INBOX_CONTENT_PADDING - INBOX_SCOPE_SLOT;

pub(crate) use multibot_core::inbox::{clean_inbox_preview, format_relative_age};
use multibot_core::inbox::{inbox_preview_text, path_leaf};

#[derive(Debug, Clone, Default)]
pub(crate) struct InboxState {
    pub active_split: InboxSplit,
    pub lifecycle: SessionLifecycle,
    pub lifecycle_menu_open: bool,
    pub selected_row: usize,
    /// Rows marked for batch triage (`x`, `Shift+J/K`, `Ctrl+Click`, `Shift+Click`). Marks
    /// only live while the same rows are on screen.
    pub marked_keys: HashSet<String>,
    /// Row index a `Shift` range grows from.
    pub selection_anchor: Option<usize>,
    pub filter_query: String,
    pub filter_focused: bool,
    /// The Inbox search bar starts hidden and opens on `Ctrl+F` / `/`.
    pub inbox_search_open: bool,
    pub last_g_press_ms: Option<i64>,
    pub step_order: Vec<String>,
    pub step_index: Option<usize>,
    pub rename: Option<InlineRenameState>,
    pub focus_handle: Option<FocusHandle>,
    pub order: RefCell<Option<InboxOrder>>,
}

/// The scope of an Inbox order snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InboxOrderContext {
    pub lifecycle: SessionLifecycle,
    pub split: InboxSplit,
    pub filter_query: String,
    pub unread_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InboxOrder {
    pub context: InboxOrderContext,
    pub keys: Vec<String>,
    /// The selected row's session key and the `selected_row` it was taken at. It keeps the
    /// highlight on the same chat while rows above it leave; any direct `selected_row` write
    /// or a new view invalidates it.
    pub selected_session_key: Option<(String, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InboxKeyOutcome {
    Ignored,
    Handled,
    OpenSession(String),
    CloseInbox,
    MarkWaiting(String),
    UndoWaiting,
    Hibernate(String),
    ToggleUnread(String),
    ToggleUnreadOnly,
    StartRename(String),
    CommitRename { session_key: String, draft: String },
    CancelRename,
}

impl InboxState {
    /// Index of the selected row in `keys`: follows the anchored session key while it is
    /// still listed, otherwise the clamped `selected_row`.
    pub(crate) fn selected_index(&self, keys: &[String]) -> usize {
        let frozen = self.order.borrow();
        if let Some((key, row)) = frozen
            .as_ref()
            .and_then(|f| f.selected_session_key.as_ref())
            && *row == self.selected_row
            && let Some(idx) = keys.iter().position(|k| k == key)
        {
            return idx;
        }
        self.selected_row.min(keys.len().saturating_sub(1))
    }

    /// Resolves the selection against `keys` and anchors it to that row's session key.
    pub(crate) fn anchor_selection(&mut self, keys: &[String]) {
        self.select_row(self.selected_index(keys), keys);
    }

    /// Selects row `idx` of `keys` and anchors the selection to its session key.
    pub(crate) fn select_row(&mut self, idx: usize, keys: &[String]) {
        let idx = idx.min(keys.len().saturating_sub(1));
        self.selected_row = idx;
        if let Some(frozen) = self.order.get_mut().as_mut() {
            frozen.selected_session_key = keys.get(idx).map(|key| (key.clone(), idx));
        }
    }

    pub(crate) fn clear_marks(&mut self) {
        self.marked_keys.clear();
        self.selection_anchor = None;
    }

    /// Toggles the mark on row `idx` and makes it the anchor of the next `Shift` range.
    pub(crate) fn toggle_mark(&mut self, idx: usize, keys: &[String]) {
        let Some(key) = keys.get(idx) else {
            return;
        };
        if !self.marked_keys.remove(key) {
            self.marked_keys.insert(key.clone());
        }
        self.selection_anchor = Some(idx);
    }

    /// Marks exactly the rows between the anchor and `idx`, so reversing direction shrinks
    /// the range, as in Windows Explorer.
    pub(crate) fn mark_range_to(&mut self, idx: usize, keys: &[String]) {
        if keys.is_empty() {
            return;
        }
        let max_idx = keys.len() - 1;
        let anchor = self
            .selection_anchor
            .unwrap_or_else(|| self.selected_index(keys))
            .min(max_idx);
        let idx = idx.min(max_idx);
        self.selection_anchor = Some(anchor);
        self.marked_keys = keys[anchor.min(idx)..=anchor.max(idx)].iter().cloned().collect();
    }

    /// `true` when the Inbox search bar is open, focused, or holding a query.
    pub(crate) fn is_search_visible(&self) -> bool {
        self.inbox_search_open || self.filter_focused || !self.filter_query.is_empty()
    }

    /// Opens the Inbox search bar and focuses it (`Ctrl+F` / `/`).
    pub(crate) fn open_search(&mut self) {
        self.inbox_search_open = true;
        self.filter_focused = true;
        self.last_g_press_ms = None;
    }

    /// Hides the Inbox search bar, clears the query and restores the full Inbox list.
    /// Returns `true` when the search bar was open or holding a query.
    pub(crate) fn close_search(&mut self) -> bool {
        let was_visible = self.is_search_visible();
        self.inbox_search_open = false;
        self.filter_focused = false;
        if !self.filter_query.is_empty() {
            self.filter_query.clear();
            self.selected_row = 0;
        }
        was_visible
    }

    /// Clamps `active_split` onto the visible (non-empty) split bar.
    ///
    /// A split that dropped to `0` sessions is hidden from the bar, so the Inbox would sit on
    /// a dead-end tab. Fall back to `All` (or the first visible split) instead.
    /// Returns `true` when `active_split` changed.
    pub(crate) fn normalize_active_split(&mut self, visible_splits: &[InboxSplit]) -> bool {
        if visible_splits.is_empty() || visible_splits.contains(&self.active_split) {
            return false;
        }
        self.active_split = if visible_splits.contains(&InboxSplit::All) {
            InboxSplit::All
        } else {
            visible_splits[0].clone()
        };
        self.selected_row = 0;
        self.last_g_press_ms = None;
        self.clear_marks();
        true
    }

    pub(crate) fn select_split(&mut self, split: InboxSplit) {
        self.active_split = split;
        self.selected_row = 0;
        self.last_g_press_ms = None;
        self.rename = None;
        self.clear_marks();
    }

    #[cfg(test)]
    pub(crate) fn select_all_split(&mut self) {
        self.select_split(InboxSplit::All);
    }

    pub(crate) fn handle_key(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        modifiers: Modifiers,
        now_ms: i64,
        visible_splits: &[InboxSplit],
        visible_session_keys: &[String],
    ) -> InboxKeyOutcome {
        // 1. Inline F2 rename takes top priority
        if let Some(ref mut rename) = self.rename {
            match rename.handle_key(key, key_char, modifiers) {
                RenameKeyOutcome::Consumed => return InboxKeyOutcome::Handled,
                RenameKeyOutcome::Commit => {
                    let session_key = rename.session_key.clone();
                    let draft = rename.draft.clone();
                    self.rename = None;
                    return InboxKeyOutcome::CommitRename { session_key, draft };
                }
                RenameKeyOutcome::Cancel => {
                    self.rename = None;
                    return InboxKeyOutcome::CancelRename;
                }
                RenameKeyOutcome::Ignored => return InboxKeyOutcome::Ignored,
            }
        }

        let max_idx = visible_session_keys.len().saturating_sub(1);
        let key_low = key.to_ascii_lowercase();

        // 2. Live filter bar editing mode
        if self.filter_focused {
            self.last_g_press_ms = None;
            if key_low == "escape" {
                // Esc closes the search bar and restores the full Inbox list; Inbox stays open
                self.close_search();
                return InboxKeyOutcome::Handled;
            }
            if key_low == "enter" {
                self.filter_focused = false;
                return InboxKeyOutcome::Handled;
            }
            if key_low == "backspace" {
                self.filter_query.pop();
                self.selected_row = 0;
                return InboxKeyOutcome::Handled;
            }
            if key_low == "down" {
                if !visible_session_keys.is_empty() {
                    self.selected_row = self
                        .selected_row
                        .min(max_idx)
                        .saturating_add(1)
                        .min(max_idx);
                }
                return InboxKeyOutcome::Handled;
            }
            if key_low == "up" {
                self.selected_row = self.selected_row.min(max_idx).saturating_sub(1);
                return InboxKeyOutcome::Handled;
            }
            if !modifiers.control && !modifiers.alt && !modifiers.platform {
                if let Some(cs) = key_char {
                    let mut added = false;
                    for ch in cs.chars() {
                        if !ch.is_control() {
                            self.filter_query.push(ch);
                            added = true;
                        }
                    }
                    if added {
                        self.selected_row = 0;
                        return InboxKeyOutcome::Handled;
                    }
                } else if key.chars().count() == 1 {
                    let ch = key.chars().next().unwrap();
                    if !ch.is_control() {
                        self.filter_query.push(if modifiers.shift {
                            ch.to_ascii_uppercase()
                        } else {
                            ch
                        });
                        self.selected_row = 0;
                        return InboxKeyOutcome::Handled;
                    }
                }
            }
            return InboxKeyOutcome::Ignored;
        }

        let no_mods =
            !modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.platform;
        let is_plain_g = no_mods && key_low == "g";
        if !is_plain_g {
            self.last_g_press_ms = None;
        }

        // Ctrl+Shift+U -> global unread-only filter
        if modifiers.control && modifiers.shift && !modifiers.alt && key_low == "u" {
            return InboxKeyOutcome::ToggleUnreadOnly;
        }

        // Ctrl+F or `/` -> open and focus the search bar
        if (modifiers.control && !modifiers.shift && !modifiers.alt && key_low == "f")
            || (no_mods && (key == "/" || key_char == Some("/")))
        {
            self.open_search();
            return InboxKeyOutcome::Handled;
        }

        // `x` -> mark or unmark the focused row for batch triage
        if no_mods && key_low == "x" {
            self.toggle_mark(self.selected_row.min(max_idx), visible_session_keys);
            return InboxKeyOutcome::Handled;
        }

        // Shift+J / Shift+Down / Shift+K / Shift+Up -> grow or shrink the marked range
        let shift_only =
            modifiers.shift && !modifiers.control && !modifiers.alt && !modifiers.platform;
        if shift_only && matches!(key_low.as_str(), "j" | "down" | "k" | "up") {
            if !visible_session_keys.is_empty() {
                let current = self.selected_row.min(max_idx);
                if self.marked_keys.is_empty() || self.selection_anchor.is_none() {
                    self.selection_anchor = Some(current);
                }
                self.selected_row = if matches!(key_low.as_str(), "j" | "down") {
                    current.saturating_add(1).min(max_idx)
                } else {
                    current.saturating_sub(1)
                };
                self.mark_range_to(self.selected_row, visible_session_keys);
            }
            return InboxKeyOutcome::Handled;
        }

        // Down: j / down / Alt+J (clamped)
        if (no_mods && (key_low == "j" || key_low == "down"))
            || (modifiers.alt && !modifiers.control && key_low == "j")
        {
            if !visible_session_keys.is_empty() {
                self.selected_row = self
                    .selected_row
                    .min(max_idx)
                    .saturating_add(1)
                    .min(max_idx);
            }
            return InboxKeyOutcome::Handled;
        }

        // Up: k / up / Alt+K (clamped before decrementing)
        if (no_mods && (key_low == "k" || key_low == "up"))
            || (modifiers.alt && !modifiers.control && key_low == "k")
        {
            self.selected_row = self.selected_row.min(max_idx).saturating_sub(1);
            return InboxKeyOutcome::Handled;
        }

        // `gg` within 600ms -> top row (reject backward clock regressions)
        if is_plain_g {
            if let Some(prev) = self.last_g_press_ms
                && now_ms >= prev
                && now_ms.saturating_sub(prev) <= DOUBLE_G_WINDOW_MS
            {
                self.selected_row = 0;
                self.last_g_press_ms = None;
            } else {
                self.last_g_press_ms = Some(now_ms);
            }
            return InboxKeyOutcome::Handled;
        }

        // `G` -> bottom row
        if (!modifiers.control && !modifiers.alt && modifiers.shift && key_low == "g")
            || (!modifiers.control && !modifiers.alt && key_char == Some("G"))
        {
            self.selected_row = max_idx;
            return InboxKeyOutcome::Handled;
        }

        // `h` / `left` -> previous split (CLAMPED; recovers to visible_splits[0] if vanished)
        if no_mods && key_low == "left" {
            if let Some(idx) = visible_splits.iter().position(|s| *s == self.active_split) {
                if idx > 0 {
                    self.active_split = visible_splits[idx - 1].clone();
                    self.selected_row = 0;
                }
            } else if let Some(first) = visible_splits.first() {
                self.active_split = first.clone();
                self.selected_row = 0;
            }
            return InboxKeyOutcome::Handled;
        }

        // `l` / `right` -> next split (CLAMPED; recovers to visible_splits[0] if vanished)
        if no_mods && key_low == "right" {
            if let Some(idx) = visible_splits.iter().position(|s| *s == self.active_split) {
                if idx + 1 < visible_splits.len() {
                    self.active_split = visible_splits[idx + 1].clone();
                    self.selected_row = 0;
                }
            } else if let Some(first) = visible_splits.first() {
                self.active_split = first.clone();
                self.selected_row = 0;
            }
            return InboxKeyOutcome::Handled;
        }

        // `Tab` / `Shift+Tab` -> cycle splits (WRAPPED)
        if !modifiers.control && !modifiers.alt && key_low == "tab" {
            if !visible_splits.is_empty() {
                let len = visible_splits.len();
                let cur = visible_splits
                    .iter()
                    .position(|s| *s == self.active_split)
                    .unwrap_or(0);
                let next = if modifiers.shift {
                    (cur + len - 1) % len
                } else {
                    (cur + 1) % len
                };
                self.active_split = visible_splits[next].clone();
                self.selected_row = 0;
            }
            return InboxKeyOutcome::Handled;
        }

        // `1..=9` -> direct row jump
        if no_mods
            && key.len() == 1
            && let Some(d) = key.chars().next().and_then(|c| c.to_digit(10))
            && (1..=9).contains(&d)
        {
            let target = (d - 1) as usize;
            if target < visible_session_keys.len() {
                self.selected_row = target;
            }
            return InboxKeyOutcome::Handled;
        }

        // `Enter` -> open selected row and arm Alt+J/K stepping
        if no_mods && key_low == "enter" {
            if !visible_session_keys.is_empty() {
                let idx = self.selected_row.min(max_idx);
                self.step_order = visible_session_keys.to_vec();
                self.step_index = Some(idx);
                return InboxKeyOutcome::OpenSession(visible_session_keys[idx].clone());
            }
            return InboxKeyOutcome::Handled;
        }

        // `Esc` closes the search bar first when it is open; then it closes Inbox
        if no_mods && key_low == "escape" && self.is_search_visible() {
            self.close_search();
            return InboxKeyOutcome::Handled;
        }

        // Then `Esc` clears the marked rows; the Inbox stays open
        if no_mods && key_low == "escape" && !self.marked_keys.is_empty() {
            self.clear_marks();
            return InboxKeyOutcome::Handled;
        }

        // `Esc` / `q` -> close Inbox
        if no_mods && (key_low == "escape" || key_low == "q") {
            return InboxKeyOutcome::CloseInbox;
        }

        // `e` / `Alt+E` -> move selected to Waiting
        if (no_mods && key_low == "e") || (modifiers.alt && !modifiers.control && key_low == "e") {
            if !visible_session_keys.is_empty() {
                let idx = self.selected_row.min(max_idx);
                return InboxKeyOutcome::MarkWaiting(visible_session_keys[idx].clone());
            }
            return InboxKeyOutcome::Handled;
        }

        if no_mods && key_low == "h" {
            return visible_session_keys
                .get(self.selected_row.min(max_idx))
                .map(|key| InboxKeyOutcome::Hibernate(key.clone()))
                .unwrap_or(InboxKeyOutcome::Handled);
        }

        // `z` / `Alt+Z` -> undo last Waiting
        if (no_mods && key_low == "z") || (modifiers.alt && !modifiers.control && key_low == "z") {
            return InboxKeyOutcome::UndoWaiting;
        }

        // `u` / `Alt+U` -> toggle read/unread
        if (no_mods && key_low == "u") || (modifiers.alt && !modifiers.control && key_low == "u") {
            if !visible_session_keys.is_empty() {
                let idx = self.selected_row.min(max_idx);
                return InboxKeyOutcome::ToggleUnread(visible_session_keys[idx].clone());
            }
            return InboxKeyOutcome::Handled;
        }

        // `F2` -> inline rename selected row
        if no_mods && key_low == "f2" {
            if !visible_session_keys.is_empty() {
                let idx = self.selected_row.min(max_idx);
                return InboxKeyOutcome::StartRename(visible_session_keys[idx].clone());
            }
            return InboxKeyOutcome::Handled;
        }

        InboxKeyOutcome::Ignored
    }
}

#[path = "inbox/lifecycle.rs"]
mod lifecycle;
#[path = "inbox/navigation.rs"]
mod navigation;
#[path = "inbox/view.rs"]
mod view;

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
