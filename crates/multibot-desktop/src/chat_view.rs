#[path = "chat_activity.rs"]
mod activity;
pub(crate) use activity::*;
#[path = "chat_actions.rs"]
mod actions;
#[path = "chat_attachments.rs"]
mod attachments;
#[path = "chat_blocks.rs"]
mod blocks;
#[path = "chat_composer.rs"]
mod composer;
#[path = "chat_folding.rs"]
mod folding;
#[path = "chat_gallery.rs"]
pub(crate) mod gallery;
#[path = "chat_image_viewer.rs"]
mod image_viewer;
#[path = "chat_incoming.rs"]
mod incoming;
#[path = "chat_interaction.rs"]
mod interaction;
#[path = "chat_markdown.rs"]
mod markdown;
#[path = "chat_messages.rs"]
mod messages;
pub(crate) use messages::ChatMessagesView;
#[path = "chat_mermaid.rs"]
mod mermaid_block;
#[path = "permission_card.rs"]
mod permission_card;
#[path = "chat_reactions.rs"]
mod reactions;
#[path = "chat_screencast2.rs"]
mod screencast2;
#[path = "chat_secrets.rs"]
mod secrets;
#[path = "chat_send.rs"]
mod send;
#[path = "chat_text.rs"]
mod text;
#[path = "chat_view_state.rs"]
mod view_state;
pub(crate) use attachments::*;
use folding::foldable_visible_ids;
pub(crate) use gallery::*;
use incoming::classify_incoming;
pub(crate) use markdown::*;
pub(crate) use reactions::*;
pub(crate) use screencast2::*;
pub(crate) use secrets::*;
pub(crate) use text::*;
pub(crate) use view_state::*;

use crate::app::{CloseOverlay, MultibotView};
use crate::icons::{self, lucide_icon};
use crate::slash_picker::SlashKeyOutcome;
use crate::state::{ActiveModal, MainSurface, SharedAppStore};
use crate::table_modal::{TableSource, extract_tables_from_markdown};
use crate::theme::{self, RADIUS_BUBBLE, RADIUS_CHIP, RADIUS_MODAL, RADIUS_ROW};
use gpui_kit::{
    AnyElement, ClipboardEntry, ClipboardItem, Context, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton,
    MouseDownEvent, MouseUpEvent, ParentElement, Pixels, Point, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window,
    base::{ElementExt, TextSelection, text::CodeBlock},
    component::{
        Disableable, Selectable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::{self, InlineToken, InputContent, Textarea},
        label::Label,
        text::{TableData, TextView},
        v_flex,
    },
    div, img,
    prelude::FluentBuilder,
    px, rgba,
};
use multibot_core::cache::sha256_hex;
use multibot_core::chat_scroll::{ChatScrollTracker, NewestChord, PendingScrollTarget};
use multibot_core::daemon_client::DaemonTarget;
use multibot_core::settings::{
    DEFAULT_CHAT_FONT_SIZE_PT, MAX_CHAT_FONT_SIZE_PT, MIN_CHAT_FONT_SIZE_PT, MultibotSettings,
};
use multibot_core::workspaces::{canonical_session_key, now_unix_ms};
use multibot_proto::{
    AgentKind, ChatMessage, ClientRequest, DiffBlock, EffortLevel, MessageBlock, MessageRole,
    PermissionDecision, PermissionLevel, PermissionPrompt, PromptQuestion, SessionOptions,
    SessionSummary, TodoItem, TodoStatus, ToolStatus,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(crate) const DIFF_FOLDED_ROWS: usize = 6;
pub(crate) const DIFF_EXPANDED_ROWS: usize = 40;
pub(crate) const MAX_PROMPT_QUESTIONS: usize = 4;
pub(crate) const MAX_PROMPT_OPTIONS: usize = 4;
pub(crate) const MAX_QUOTE_LINES: usize = 10;
pub(crate) const DOUBLE_CLICK_DRAG_THRESHOLD_PX: f32 = 4.0;
pub(crate) const DOUBLE_CLICK_WINDOW_MS: u64 = 500;
pub(crate) const MAX_IMAGE_ATTACHMENTS: usize = 10;
pub(crate) const MAX_FILE_ATTACHMENTS: usize = 10;
pub(crate) const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub(crate) const MAX_FILE_BYTES: u64 = 200 * 1024 * 1024;
const REACTION_QUOTE_MAX_UTF16: usize = 80;
const REMOTE_NAME_MAX_BYTES: usize = 80;

// ============================================================================
// 7. MultibotView Chat Actions & Rich Rendering
// ============================================================================

impl MultibotView {
    fn active_chat_tab_key(&self) -> String {
        self.selection
            .selected_session
            .as_ref()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "__default__".to_string())
    }

    pub(crate) fn effective_font_size_pt(&self) -> u16 {
        self.chat_state
            .font_size_pt
            .clamp(MIN_CHAT_FONT_SIZE_PT, MAX_CHAT_FONT_SIZE_PT)
    }

    pub(crate) fn zoom_chat_font(&mut self, delta: i16, cx: &mut Context<Self>) {
        let next = self.chat_state.zoom_font(delta);
        self.settings.chat_font_size_pt = next;
        cx.notify();
    }

    pub(crate) fn reset_chat_font(&mut self, cx: &mut Context<Self>) {
        let next = self.chat_state.reset_font();
        self.settings.chat_font_size_pt = next;
        cx.notify();
    }

    pub(crate) fn follow_chat_from_composer(&mut self, cx: &mut Context<Self>) {
        if self.chat_state.scroll.follow_bottom
            && !self.chat_state.scroll.scrolled_up
            && self.chat_state.scroll.unread_divider_msg_idx.is_none()
            && self.chat_state.scroll.unread_visit == multibot_core::chat_scroll::UnreadVisit::Read
            && self.chat_state.scroll.new_messages_while_scrolled_up == 0
            && self.chat_state.prepend_scroll_anchor.is_none()
            && self.chat_state.reload_scroll_anchor.is_none()
        {
            return;
        }
        self.chat_state.scroll.sent_message();
        self.chat_state.prepend_scroll_anchor = None;
        self.chat_state.reload_scroll_anchor = None;
        self.chat_state.scroll_handle.scroll_to_bottom();
        cx.notify();
    }

    pub(crate) fn jump_to_newest(&mut self, cx: &mut Context<Self>) {
        self.chat_state.scroll.jump_to_bottom();
        self.chat_state.reload_scroll_anchor = None;
        self.chat_state.clear_nav_focus();
        self.chat_state.close_message_menu();
        cx.notify();
    }

    pub(crate) fn toggle_todo_drawer(&mut self, cx: &mut Context<Self>) -> bool {
        let key = self.active_chat_tab_key();
        let entry = self.chat_state.todo_drawer_open.entry(key).or_insert(false);
        *entry = !*entry;
        let open = *entry;
        cx.notify();
        open
    }

    fn tool_chat_key(&self) -> String {
        self.selection
            .selected_session
            .as_ref()
            .map(|session| self.session_key_for(session))
            .unwrap_or_else(|| "__default__".into())
    }

    pub(crate) fn show_tool_calls(&self) -> bool {
        self.chat_state
            .show_all_tools
            .contains(&self.tool_chat_key())
    }

    fn tool_cluster_open(&self, msg: &ChatMessage, msg_idx: usize) -> bool {
        let chat = self.tool_chat_key();
        let message = tool_cluster_key(msg, msg_idx);
        self.chat_state
            .tool_cluster_overrides
            .get(&(chat.clone(), message))
            .copied()
            .unwrap_or(false)
    }

    pub(crate) fn toggle_all_tool_steps(&mut self, cx: &mut Context<Self>) -> bool {
        let chat = self.tool_chat_key();
        let show = !self.chat_state.show_all_tools.contains(&chat);
        self.chat_state
            .tool_cluster_overrides
            .retain(|(key, _), _| key != &chat);
        let prefix = format!("{chat}:");
        self.chat_state
            .expanded_tools
            .retain(|key| !key.starts_with(&prefix));
        self.chat_state
            .expanded_diffs
            .retain(|key| !key.starts_with(&prefix));
        if show {
            self.chat_state.show_all_tools.insert(chat);
        } else {
            self.chat_state.show_all_tools.remove(&chat);
        }
        self.chat_state.clear_nav_focus();
        self.chat_state.close_message_menu();
        let query = self.chat_state.find_query.clone();
        self.chat_state
            .update_find_query(query, &self.history.messages, show);
        cx.notify();
        show
    }

    pub(crate) fn copy_latest_code_block(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(code) = extract_latest_code_block(&self.history.messages) {
            cx.write_to_clipboard(ClipboardItem::new_string(code));
            self.notice = Some("Copied latest code block.".into());
            cx.notify();
            true
        } else {
            self.notice = Some("No code block in this chat.".into());
            cx.notify();
            false
        }
    }

    fn load_history_near_top(&mut self, cx: &mut Context<Self>) {
        let handle = &self.chat_state.scroll_handle;
        let top_distance = f32::from(-handle.offset().y).max(0.0);
        // Opening a long unread chat starts at y = 0 before the divider aligns, which
        // must not read as the reader asking for older pages.
        if self.has_unloaded_older_history()
            && !self.chat_state.scroll.is_scroll_settling()
            && self.chat_state.scroll.scrolled_up
            && !self.is_loading_older_history()
            && f32::from(handle.max_offset().y) > 0.0
            && top_distance <= 200.0
        {
            self.load_older_history(cx);
        }
    }

    fn render_chat_messages(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_attachments_if_history_changed(cx);
        let visible_messages = project_visible_messages_with_overrides(
            &self.history.messages,
            &self.chat_state.local_reactions,
            &self.chat_state.local_reaction_removals,
            self.show_tool_calls(),
        );
        let trailing_prose_options = detect_trailing_prose_options(&self.history.messages);
        let active_find_idx = self.chat_state.active_find_message_index();
        if !self.settings.fold_old_background_updates {
            self.chat_state.foldable_updates.clear();
        } else if !self.chat_state.drag_selecting {
            // Held still during a drag, so a new reply never folds text under the pointer.
            self.chat_state.foldable_updates = foldable_visible_ids(
                &self.history.messages,
                &visible_messages,
                &self.chat_state.find_matches,
            );
        }
        let focus_opened_update = self
            .chat_state
            .focused_message_idx
            .and_then(|idx| visible_messages.get(idx))
            .map(|vis| vis.message.id.clone())
            .filter(|id| self.chat_state.foldable_updates.contains(id));

        let unread_visible_idx = self
            .chat_state
            .scroll
            .unread_divider_msg_idx
            .and_then(|idx| {
                visible_messages
                    .iter()
                    .position(|message| message.original_index >= idx)
            });
        match std::mem::take(&mut self.chat_state.scroll.pending_scroll) {
            // GPUI latches this request and applies it against the NEW layout's scroll_max.
            PendingScrollTarget::Bottom => {
                self.chat_state.scroll_handle.scroll_to_bottom();
                self.chat_state.scroll.bottom_scroll_pending = true;
            }
            PendingScrollTarget::UnreadDivider(_) => {
                if let Some(idx) = unread_visible_idx {
                    self.chat_state.scroll.bottom_scroll_pending = false;
                    self.chat_state.scroll_handle.scroll_to_top_of_item(idx);
                    self.chat_state.scroll.divider_scroll_target = Some(idx);
                } else {
                    self.chat_state.scroll.jump_to_bottom();
                    self.chat_state.reload_scroll_anchor = None;
                    self.chat_state.scroll.pending_scroll = PendingScrollTarget::None;
                    self.chat_state.scroll.bottom_scroll_pending = true;
                    self.chat_state.scroll_handle.scroll_to_bottom();
                }
            }
            PendingScrollTarget::None => {}
        }
        let view = cx.entity().downgrade();
        // Visible messages come first so unread-divider indices remain exact.
        let mut msg_col = v_flex()
            .on_children_prepainted(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let handle = &this.chat_state.scroll_handle;
                    let size = handle.bounds().size;
                    let content_height = handle.max_offset().y;
                    // A latched bottom scroll has to land before anything samples the
                    // offset: a document still sitting at y = 0 reads as "scrolled up"
                    // and would trap the chat at its top.
                    let applied_bottom = this.chat_state.scroll.bottom_scroll_pending;
                    // Focus styling can resize content; don't undo keyboard message navigation.
                    if applied_bottom
                        || ((size != this.chat_state.viewport_size
                            || (content_height != this.chat_state.scroll_content_height
                                && this.chat_state.focused_message_idx.is_none()))
                            && this.chat_state.scroll.follow_bottom)
                    {
                        let handle = &this.chat_state.scroll_handle;
                        let offset = Point {
                            x: handle.offset().x,
                            y: -handle.max_offset().y,
                        };
                        if handle.offset() != offset {
                            handle.set_offset(offset);
                            cx.notify();
                        }
                        this.chat_state.scroll.bottom_scroll_pending = false;
                    }
                    this.chat_state.viewport_size = size;
                    this.chat_state.scroll_content_height = content_height;
                    // A chat that already showed a frame can miss GPUI's item scroll when the
                    // divider row is new; align it here once the row has bounds.
                    if !this.chat_state.scroll.follow_bottom
                        && this.chat_state.prepend_scroll_anchor.is_none()
                        && let Some(idx) = this.chat_state.scroll.divider_scroll_target
                        && let Some(item) = this.chat_state.scroll_handle.bounds_for_item(idx)
                    {
                        let handle = &this.chat_state.scroll_handle;
                        let max = handle.max_offset().y;
                        // GPUI stores item bounds before applying this handle's scroll offset.
                        let y = (handle.bounds().top() - item.top()).clamp(-max, px(0.0));
                        if handle.offset().y != y {
                            handle.set_offset(Point {
                                x: handle.offset().x,
                                y,
                            });
                            cx.notify();
                        }
                        this.chat_state.scroll.divider_scroll_target = None;
                    }
                    if let Some((old_max, old_offset)) =
                        this.chat_state.prepend_scroll_anchor.take()
                    {
                        let handle = &this.chat_state.scroll_handle;
                        let mut offset = old_offset;
                        offset.y -= handle.max_offset().y - old_max;
                        handle.set_offset(offset);
                        if this.chat_state.drag_selecting {
                            // A drag held at the top has new room to scroll into.
                            this.chat_state.drag_scroll_reproject = true;
                            this.update_drag_scroll(window, cx);
                        }
                        cx.notify();
                    } else if let Some(anchor) = this.chat_state.reload_scroll_anchor.take() {
                        let handle = &this.chat_state.scroll_handle;
                        let max = handle.max_offset().y;
                        let new_idx = anchor.anchor_msg_id.as_deref().and_then(|id| {
                            let visible = project_visible_messages_with_overrides(
                                &this.history.messages,
                                &this.chat_state.local_reactions,
                                &this.chat_state.local_reaction_removals,
                                this.show_tool_calls(),
                            );
                            visible
                                .iter()
                                .position(|vis| vis.message.id.as_str() == id)
                        });
                        let y = match new_idx.and_then(|idx| handle.bounds_for_item(idx)) {
                            Some(item) => (handle.bounds().top() - item.top()
                                + anchor.item_top_offset)
                                .clamp(-max, px(0.0)),
                            None => (-max + anchor.fallback_distance_from_bottom)
                                .clamp(-max, px(0.0)),
                        };
                        handle.set_offset(Point {
                            x: handle.offset().x,
                            y,
                        });
                        cx.notify();
                    } else if !applied_bottom
                        && this.chat_state.scroll.divider_scroll_target.is_none()
                    {
                        let handle = &this.chat_state.scroll_handle;
                        let distance = f32::from(handle.max_offset().y + handle.offset().y);
                        if this.chat_state.scroll.sync_position(distance) {
                            cx.notify();
                        }
                    }
                    this.load_history_near_top(cx);
                    if std::mem::take(&mut this.chat_state.drag_scroll_reproject) {
                        this.defer_drag_selection_projection(window, cx);
                    }
                });
            })
            .id("chat-scroll")
            .test_support()
            .h_full()
            .min_h_0()
            .w_full()
            .gap_3()
            // Keep the first and final items clear of the floating pills while history
            // scrolls transparently behind both overlays.
            .pt(px(self.chat_state.header_height + 12.0))
            .pb(px(self.chat_state.composer_height + 12.0))
            .px_4()
            .overflow_y_scroll()
            .track_scroll(&self.chat_state.scroll_handle)
            .on_scroll(cx.listener(|this, _, _, cx| {
                let handle = &this.chat_state.scroll_handle;
                let distance = f32::from(handle.max_offset().y + handle.offset().y);
                this.chat_state.scroll.sync_position(distance);
                this.load_history_near_top(cx);
                cx.notify();
            }))
            .capture_any_mouse_down(cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                if ev.button == MouseButton::Left {
                    this.chat_state.stop_drag_selection();
                    this.chat_state.drag_armed = true;
                    this.chat_state.drag_selecting =
                        TextSelection::is_selectable_at(ev.position, window, cx);
                    this.chat_state.drag_pointer = Some(ev.position);
                    this.chat_state.selection_quote_popover = None;
                    // Clicking the transcript ends message navigation. An open menu still needs
                    // the message its rows act on.
                    if !this.chat_state.message_action_menu_open {
                        // Folding it again now would move the text under the pointer.
                        if let Some(id) = &focus_opened_update {
                            this.chat_state.expanded_folded_updates.insert(id.clone());
                        }
                        this.chat_state.clear_nav_focus();
                    }
                }
            }));

        if !visible_messages.is_empty() {
            let last_visible_orig_idx = visible_messages.last().map(|v| v.original_index);
            let latest_visible_assistant_orig_idx = visible_messages
                .iter()
                .rev()
                .find(|v| v.message.role == MessageRole::Assistant)
                .map(|v| v.original_index);

            for (vis_idx, vis) in visible_messages.iter().enumerate() {
                let msg = vis.message;
                let orig_idx = vis.original_index;
                let is_user = msg.role == MessageRole::User;
                let is_latest = last_visible_orig_idx == Some(orig_idx);
                let is_focused = self.chat_state.focused_message_idx == Some(vis_idx);
                let is_find_hit = active_find_idx == Some(vis_idx);
                let failed_send = self.chat_state.failed_sends.get(&msg.id);
                let foldable = self.chat_state.foldable_updates.contains(&msg.id);
                let folded = foldable
                    && !is_focused
                    && !self.chat_state.expanded_folded_updates.contains(&msg.id);

                let msg_id_down = msg.id.clone();
                let msg_id_up = msg.id.clone();
                let msg_id_press = (!is_user && !folded).then(|| msg.id.clone());
                let msg_visible_text = message_visible_text(msg);
                let msg_text_up = msg_visible_text.clone();
                let has_timestamp = msg.timestamp_ms.is_some();
                let incoming = is_user
                    .then(|| classify_incoming(&msg_visible_text))
                    .flatten();
                let user_bubble = is_user && incoming.is_none();
                let full_body = incoming.is_none() && !folded;

                let mut body_col = v_flex().w_full().min_w_0().gap_2();
                if foldable && !folded {
                    body_col = body_col.child(self.render_collapse_update(msg, vis_idx, cx));
                }
                let uploaded_files = if full_body {
                    message_uploaded_files(msg)
                } else {
                    Vec::new()
                };
                let rendered_image_urls: Vec<String> = if full_body {
                    message_image_urls(msg)
                        .into_iter()
                        .filter(|url| {
                            let failed_without_cache = self.chat_state.image_fetch_state.get(url)
                                == Some(&ImageFetchState::Failed)
                                && self.cached_remote_image_path(url).is_none();
                            !(failed_without_cache && !msg_visible_text.trim().is_empty())
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let user_strip_tokens: Vec<String> = if is_user && incoming.is_none() {
                    message_uploaded_file_raw_paths(msg)
                        .into_iter()
                        .chain(rendered_image_urls.iter().cloned())
                        .collect()
                } else {
                    Vec::new()
                };

                // Compact 1-line clickable quote header when message quotes an earlier turn.
                let parsed_quote = parse_quoted_message(&msg_visible_text).filter(|_| full_body);
                if let Some(ref pq) = parsed_quote {
                    let quoted_id_target = msg.quoted_message_id.clone();
                    let quoted_source_target = pq.source.clone();
                    body_col = body_col.child(
                        div()
                            .id(SharedString::from(format!("quote-ref-{orig_idx}")))
                            .role(Role::Button)
                            .test_support()
                            .px_2p5()
                            .py_1()
                            .rounded(RADIUS_ROW)
                            .bg(theme::bg_canvas())
                            .border_l_2()
                            .border_color(theme::accent_blue())
                            .hover(|s| s.bg(theme::bg_hover()))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .truncate()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(vis_target) = find_visible_quote_target(
                                        &this.history.messages,
                                        &this.chat_state.local_reactions,
                                        &this.chat_state.local_reaction_removals,
                                        quoted_id_target.as_deref(),
                                        &quoted_source_target,
                                        this.show_tool_calls(),
                                    ) {
                                        this.chat_state.scroll_handle.scroll_to_item(vis_target);
                                        cx.notify();
                                    }
                                }),
                            )
                            .flex()
                            .items_center()
                            .gap_1()
                            .tooltip(|window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Go to replied message")
                                    .build(window, cx)
                            })
                            .child(lucide_icon(icons::CORNER_DOWN_LEFT, 14.0))
                            .child(div().min_w_0().truncate().child(
                                Label::new(pq.preview.clone()).text_color(theme::text_muted()),
                            )),
                    );
                }

                if full_body && !msg.blocks.is_empty() {
                    let mut saw_primary_active_prompt = false;
                    let mut stripped_quote_prefix = false;
                    let tool_count = msg
                        .blocks
                        .iter()
                        .filter(|b| matches!(b, MessageBlock::ToolUse { .. }))
                        .count();
                    let mut tool_cluster_rendered = false;
                    for (block_idx, block) in msg.blocks.iter().enumerate() {
                        match block {
                            MessageBlock::Text { text } => {
                                let mut display_text = if !stripped_quote_prefix
                                    && parsed_quote.is_some()
                                    && !text.is_empty()
                                {
                                    stripped_quote_prefix = true;
                                    strip_rendered_quote_prefix(text)
                                } else {
                                    text.clone()
                                };
                                if is_user && !user_strip_tokens.is_empty() {
                                    display_text = strip_rendered_attachment_tokens(
                                        &display_text,
                                        &user_strip_tokens,
                                    );
                                }
                                if !display_text.trim().is_empty() {
                                    if is_user {
                                        body_col = body_col.child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "msg-user-text-{orig_idx}-{block_idx}"
                                                )))
                                                .test_support()
                                                .text_size(px(self.effective_font_size_pt() as f32))
                                                .text_color(theme::text_primary())
                                                .child(self.render_user_text(
                                                    SharedString::from(format!(
                                                        "msg-user-md-{orig_idx}-{block_idx}"
                                                    )),
                                                    display_text,
                                                    orig_idx,
                                                    cx,
                                                )),
                                        );
                                    } else {
                                        body_col =
                                            body_col.child(self.render_markdown_with_actions(
                                                SharedString::from(format!(
                                                    "msg-md-{orig_idx}-{block_idx}"
                                                )),
                                                display_text,
                                                orig_idx,
                                                cx,
                                            ));
                                    }
                                }
                            }
                            MessageBlock::ToolUse {
                                call_id,
                                name,
                                summary,
                                detail,
                                status,
                                diff,
                                output,
                            } => {
                                if !self.show_tool_calls() {
                                    continue;
                                }
                                if !tool_cluster_rendered {
                                    body_col = body_col.child(
                                        self.render_tool_cluster(msg, orig_idx, tool_count, cx),
                                    );
                                    tool_cluster_rendered = true;
                                }
                                if !self.tool_cluster_open(msg, orig_idx) {
                                    continue;
                                }
                                body_col = body_col.child(self.render_tool_step_block(
                                    msg,
                                    orig_idx,
                                    block_idx,
                                    call_id,
                                    name,
                                    summary,
                                    detail,
                                    *status,
                                    diff.as_ref(),
                                    output.as_deref(),
                                    cx,
                                ));
                            }
                            MessageBlock::Image {
                                url,
                                local_path,
                                alt,
                            } => {
                                if is_image_block_covered_by_uploaded_files(
                                    url.as_deref(),
                                    local_path.as_deref(),
                                    &uploaded_files,
                                ) {
                                    continue;
                                }
                                body_col = body_col.child(self.render_image_block(
                                    url.as_deref(),
                                    local_path.as_deref(),
                                    alt,
                                    &format!("{orig_idx}-block-{block_idx}"),
                                    cx,
                                ));
                            }
                            MessageBlock::QuestionPrompt {
                                prompt_id,
                                questions,
                                ..
                            } => {
                                let partially_answered_latest_assistant =
                                    latest_visible_assistant_orig_idx == Some(orig_idx)
                                        && !self.chat_state.answered_prompts.contains(prompt_id)
                                        && self
                                            .chat_state
                                            .answered_questions
                                            .get(prompt_id)
                                            .is_some_and(|set| !set.is_empty());
                                let is_active_prompt =
                                    is_latest || partially_answered_latest_assistant;
                                let is_primary_active_prompt =
                                    is_active_prompt && !saw_primary_active_prompt;
                                if let Some(card) = self.render_question_prompt_block(
                                    orig_idx,
                                    block_idx,
                                    prompt_id,
                                    questions,
                                    is_active_prompt,
                                    is_primary_active_prompt,
                                    cx,
                                ) {
                                    if is_primary_active_prompt {
                                        saw_primary_active_prompt = true;
                                    }
                                    body_col = body_col.child(card);
                                }
                            }
                        }
                    }
                } else if full_body {
                    let mut display_text = parsed_quote
                        .as_ref()
                        .map(|pq| pq.body.clone())
                        .unwrap_or_else(|| msg.text.clone());
                    if is_user && !user_strip_tokens.is_empty() {
                        display_text =
                            strip_rendered_attachment_tokens(&display_text, &user_strip_tokens);
                    }
                    if !display_text.trim().is_empty() {
                        if is_user {
                            body_col = body_col.child(
                                div()
                                    .text_size(px(self.effective_font_size_pt() as f32))
                                    .text_color(theme::text_primary())
                                    .child(self.render_user_text(
                                        SharedString::from(format!("msg-user-md-{orig_idx}")),
                                        display_text,
                                        orig_idx,
                                        cx,
                                    )),
                            );
                        } else {
                            body_col = body_col.child(self.render_markdown_with_actions(
                                SharedString::from(format!("msg-md-{orig_idx}")),
                                display_text,
                                orig_idx,
                                cx,
                            ));
                        }
                    }
                }

                if full_body {
                    for (image_idx, url) in rendered_image_urls.iter().enumerate() {
                        body_col = body_col.child(self.render_image_block(
                            Some(url),
                            None,
                            "",
                            &format!("{orig_idx}-url-{image_idx}"),
                            cx,
                        ));
                    }
                    if !uploaded_files.is_empty() {
                        let mut att_row = h_flex().w_full().flex_wrap().items_center().gap_2();
                        for (file_idx, file) in uploaded_files.iter().enumerate() {
                            if file.is_image {
                                att_row = att_row.child(self.render_uploaded_image_block(
                                    file,
                                    &format!("{orig_idx}-upload-{file_idx}"),
                                    cx,
                                ));
                            } else {
                                att_row = att_row.child(self.render_file_attachment_card(
                                    file,
                                    &format!("{orig_idx}-{file_idx}"),
                                    cx,
                                ));
                            }
                        }
                        body_col = body_col.child(att_row);
                    }
                }

                // Strictly gated trailing prose option fallback on latest assistant message ONLY.
                if is_latest
                    && !is_user
                    && let Some(ref prose_opts) = trailing_prose_options
                {
                    body_col = body_col.child(self.render_prose_options_card(prose_opts, cx));
                }

                // Message container (status-free chrome: NO "Sending...", clock, read-check, ETA, model badges).
                let bubble_border = if is_find_hit || is_focused {
                    theme::accent_blue()
                } else {
                    theme::border_subtle()
                };

                let bubble = if folded {
                    self.render_folded_update(msg, vis_idx, cx)
                } else if let Some(incoming) = incoming {
                    self.render_incoming_message(
                        msg,
                        orig_idx,
                        incoming,
                        is_find_hit || is_focused,
                        cx,
                    )
                } else if is_user {
                    v_flex()
                        .id(SharedString::from(format!("msg-bubble-{orig_idx}")))
                        .role(Role::Button)
                        .test_support()
                        .w_auto()
                        .min_w_0()
                        .max_w_full()
                        .px_4()
                        .py_2p5()
                        .rounded(RADIUS_BUBBLE)
                        .bg(theme::bg_user_bubble())
                        .when(is_find_hit || is_focused, |el| {
                            el.border_1().border_color(bubble_border)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, _| {
                                let x: f32 = ev.position.x.into();
                                let y: f32 = ev.position.y.into();
                                this.chat_state.pointer_down_origin =
                                    Some((msg_id_down.clone(), x, y, Instant::now()));
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseUpEvent, _, cx| {
                                let x: f32 = ev.position.x.into();
                                let y: f32 = ev.position.y.into();
                                let now = Instant::now();
                                let down = this.chat_state.pointer_down_origin.take();
                                let prev_click = this.chat_state.last_click_record.clone();
                                this.chat_state.last_click_record =
                                    Some((msg_id_up.clone(), x, y, now));
                                let down_info = down
                                    .as_ref()
                                    .map(|(did, dx, dy, _)| (did.as_str(), *dx, *dy));
                                let prev_info = prev_click.as_ref().map(|(pid, px, py, t)| {
                                    (
                                        pid.as_str(),
                                        *px,
                                        *py,
                                        now.duration_since(*t).as_millis() as u64,
                                    )
                                });
                                if should_toggle_double_click_on_bubble(
                                    ev.click_count,
                                    &msg_id_up,
                                    down_info,
                                    prev_info,
                                    (x, y),
                                ) {
                                    this.toggle_local_reaction(
                                        &msg_id_up,
                                        &msg_text_up,
                                        ReactionEmoji::Like,
                                        cx,
                                    );
                                }
                            }),
                        )
                        .child(body_col)
                } else {
                    v_flex()
                        .id(SharedString::from(format!("msg-bubble-{orig_idx}")))
                        .role(Role::Button)
                        .test_support()
                        .w_auto()
                        .min_w_0()
                        .max_w_full()
                        .self_start()
                        .px_4()
                        .py_3()
                        .rounded(RADIUS_BUBBLE)
                        .bg(theme::bg_surface())
                        .border_1()
                        .border_color(bubble_border)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, _| {
                                let x: f32 = ev.position.x.into();
                                let y: f32 = ev.position.y.into();
                                this.chat_state.pointer_down_origin =
                                    Some((msg_id_down.clone(), x, y, Instant::now()));
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseUpEvent, _, cx| {
                                let x: f32 = ev.position.x.into();
                                let y: f32 = ev.position.y.into();
                                let now = Instant::now();
                                let down = this.chat_state.pointer_down_origin.take();
                                let prev_click = this.chat_state.last_click_record.clone();
                                this.chat_state.last_click_record =
                                    Some((msg_id_up.clone(), x, y, now));
                                let down_info = down
                                    .as_ref()
                                    .map(|(did, dx, dy, _)| (did.as_str(), *dx, *dy));
                                let prev_info = prev_click.as_ref().map(|(pid, px, py, t)| {
                                    (
                                        pid.as_str(),
                                        *px,
                                        *py,
                                        now.duration_since(*t).as_millis() as u64,
                                    )
                                });
                                if should_toggle_double_click_on_bubble(
                                    ev.click_count,
                                    &msg_id_up,
                                    down_info,
                                    prev_info,
                                    (x, y),
                                ) {
                                    this.toggle_local_reaction(
                                        &msg_id_up,
                                        &msg_text_up,
                                        ReactionEmoji::Like,
                                        cx,
                                    );
                                }
                            }),
                        )
                        .child(body_col)
                };

                let bubble = bubble
                    .capture_any_mouse_down(cx.listener(
                        move |this, ev: &MouseDownEvent, window, cx| {
                            if ev.button != MouseButton::Right {
                                // A reply the user is selecting from must not fold later.
                                if ev.button == MouseButton::Left
                                    && !this.chat_state.message_action_menu_open
                                    && let Some(id) = &msg_id_press
                                {
                                    this.chat_state.expanded_folded_updates.insert(id.clone());
                                }
                                return;
                            }
                            let selected = TextSelection::selected_text(window, cx);
                            this.chat_state.context_menu_selected_text =
                                (!selected.trim().is_empty()).then_some(selected);
                            this.chat_state.context_menu_download = None;
                            this.chat_state.selection_quote_popover = None;
                            this.chat_state.clear_queued_focus();
                            this.chat_state.focused_message_idx = Some(vis_idx);
                            this.chat_state.message_action_menu_open = true;
                            this.chat_state.reaction_picker_open = false;
                            this.chat_state.message_action_index = 1;
                            // Reserve room for the optional Download image row.
                            let menu_height = if has_timestamp { 308.0 } else { 276.0 };
                            this.chat_state.message_context_position =
                                Some(interaction::clamp_chat_popover(
                                    ev.position,
                                    this.chat_state.panel_bounds,
                                    224.0,
                                    menu_height,
                                ));
                            this.focus_chat_panel(window, cx);
                            cx.notify();
                        },
                    ))
                    // Capture opens the menu without stopping so image cards can add their row.
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
                let mut msg_wrapper = v_flex()
                    .w_full()
                    .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                    .mx_auto()
                    .flex_shrink_0()
                    .gap_1();
                if unread_visible_idx == Some(vis_idx) {
                    msg_wrapper = msg_wrapper.child(
                        h_flex()
                            .id("chat-unread-divider")
                            .test_support()
                            .w_full()
                            .items_center()
                            .gap_3()
                            .py_2()
                            .child(div().flex_1().h(px(1.0)).bg(theme::accent_blue()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme::accent_blue())
                                    .rounded(RADIUS_CHIP)
                                    .bg(theme::bg_surface())
                                    .border_1()
                                    .border_color(theme::accent_blue())
                                    .px_2()
                                    .py_0p5()
                                    .child("New"),
                            )
                            .child(div().flex_1().h(px(1.0)).bg(theme::accent_blue())),
                    );
                }
                msg_wrapper = msg_wrapper.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .max_w(px(if user_bubble { 560.0 } else { 680.0 }))
                        .when(user_bubble, |el| el.self_end().justify_end())
                        .child(bubble),
                );

                // Compact emoji reaction badges folded onto this target message.
                if !vis.reactions.is_empty() {
                    let mut badges = h_flex()
                        .id(SharedString::from(format!("msg-reactions-{orig_idx}")))
                        .gap_1()
                        .when(user_bubble, |el| el.justify_end());
                    for &(emoji, count) in &vis.reactions {
                        let label = if count > 1 {
                            format!("{} {count}", emoji.glyph())
                        } else {
                            emoji.glyph().to_string()
                        };
                        let tid = msg.id.clone();
                        let ttext = msg_visible_text.clone();
                        badges = badges.child(
                            div()
                                .id(SharedString::from(format!(
                                    "react-badge-{orig_idx}-{}",
                                    emoji.bit()
                                )))
                                .role(Role::Button)
                                .test_support()
                                .px_2()
                                .py_0p5()
                                .rounded(RADIUS_CHIP)
                                .bg(theme::bg_surface())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .hover(|s| s.bg(theme::bg_hover()))
                                .cursor_pointer()
                                .text_xs()
                                .text_color(theme::text_primary())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_local_reaction(&tid, &ttext, emoji, cx);
                                    }),
                                )
                                .child(label),
                        );
                    }
                    msg_wrapper = msg_wrapper.child(badges);
                }

                // ONLY genuine send failure renders an inline red retry strip.
                if let Some(failed) = failed_send {
                    let retry_id = failed.message_id.clone();
                    msg_wrapper = msg_wrapper.child(
                        h_flex().w_full().justify_end().child(
                            div()
                                .id(SharedString::from(format!("retry-send-{orig_idx}")))
                                .role(Role::Button)
                                .test_support()
                                .px_3()
                                .py_1()
                                .rounded(RADIUS_CHIP)
                                .bg(theme::error_strip_bg())
                                .border_1()
                                .border_color(theme::error_strip_border())
                                .cursor_pointer()
                                .text_xs()
                                .text_color(theme::accent_red())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.retry_failed_send(&retry_id, cx);
                                    }),
                                )
                                .child(if failed.skipped.is_some() {
                                    "Not delivered · click to retry"
                                } else {
                                    "Not sent · click to retry"
                                }),
                        ),
                    );
                }

                msg_col = msg_col.child(msg_wrapper);
            }
        }

        if let Some(height) = self.chat_state.messages_footer_height {
            msg_col = msg_col.child(div().w_full().h(height).flex_shrink_0());
        }
        msg_col
    }

    pub(crate) fn render_chat_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.sync_chat_interaction_session(cx);
        let header_title = match &self.selection.selected_session {
            Some(s) => s.title.clone(),
            None if self.chat_state.draft_session.is_some() => "New chat".to_string(),
            None => "Multibot · Ready".to_string(),
        };
        let is_working = self.is_active_chat_working();
        let mut confirmed_end = self.history.messages.len();
        if let Some(session) = self.selection.selected_session.as_ref() {
            let key = self.session_key_for(session);
            if let Some(pending) = self.history.pending_sent_messages.get(&key) {
                confirmed_end = self
                    .history
                    .messages
                    .iter()
                    .position(|m| pending.iter().any(|p| p.message.id == m.id))
                    .unwrap_or(confirmed_end);
            }
        }
        let mut live_activity = None;
        if is_working || self.has_active_subworkers() {
            let subworkers = self
                .selection
                .selected_session
                .as_ref()
                .map(|session| session.subworkers.as_slice())
                .unwrap_or_default();
            let confirmed_messages = &self.history.messages[..confirmed_end];
            let turn_start = confirmed_messages
                .iter()
                .rposition(|message| message.role == MessageRole::User)
                .map_or(0, |index| index + 1);
            let has_activity = confirmed_messages[turn_start..].iter().any(|message| {
                message
                    .blocks
                    .iter()
                    .any(|block| matches!(block, MessageBlock::ToolUse { .. }))
            });
            let parent_label = activity_label(confirmed_messages);
            let workers = format!(
                "{} {}",
                subworkers.len(),
                if subworkers.len() == 1 {
                    "worker"
                } else {
                    "workers"
                }
            );
            let label = if !is_working {
                format!("Ready to chat · {workers} running")
            } else if subworkers.is_empty() {
                parent_label
            } else {
                format!("{parent_label} · {workers}")
            };
            let expandable = has_activity || !subworkers.is_empty();
            let expanded = expandable && self.chat_state.live_activity_expanded;
            let mut activity = v_flex()
                .id("chat-live-activity-container")
                .test_support()
                .w_full()
                .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                .mx_auto()
                .px_2()
                .gap_1p5();
            let activity_row = h_flex()
                .id("chat-live-activity")
                .test_support()
                .self_start()
                .max_w_full()
                .py_1p5()
                .gap_2()
                .items_center()
                .when_some(self.chat_state.busy_dots.clone(), |el, dots| el.child(dots))
                .when(!is_working, |el| {
                    el.child(
                        div()
                            .id("chat-worker-status-dot")
                            .test_support()
                            .size(px(5.0))
                            .rounded(RADIUS_CHIP)
                            .bg(theme::text_muted()),
                    )
                })
                .child(
                    Label::new(label)
                        .id("chat-activity-label")
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .truncate(),
                )
                .when(expandable, |el| {
                    el.tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Expand / collapse live steps")
                            .build(window, cx)
                    })
                    .role(Role::Button)
                    .aria_label("Show current activity")
                    .aria_expanded(expanded)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat_state.live_activity_expanded =
                            !this.chat_state.live_activity_expanded;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("chat-live-activity-chevron")
                            .test_support()
                            .text_color(theme::text_muted())
                            .child(lucide_icon(
                                if expanded {
                                    icons::CHEVRON_DOWN
                                } else {
                                    icons::CHEVRON_RIGHT
                                },
                                12.0,
                            )),
                    )
                });
            if expanded {
                let mut steps = v_flex()
                    .id("chat-live-activity-steps")
                    .test_support()
                    .w_full()
                    .gap_1p5()
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .rounded(RADIUS_ROW)
                    .bg(theme::bg_surface())
                    .p_2();
                if !subworkers.is_empty() {
                    let mut workers = v_flex()
                        .id("chat-live-subworkers")
                        .test_support()
                        .flex_shrink_0()
                        .gap_1p5()
                        .child(
                            Label::new("Active workers")
                                .text_xs()
                                .text_color(theme::text_secondary()),
                        );
                    let now = now_unix_ms();
                    for (index, worker) in subworkers.iter().enumerate() {
                        let folder = worker
                            .cwd
                            .as_deref()
                            .map(extract_basename)
                            .filter(|folder| !folder.is_empty() && *folder != worker.label);
                        let title = folder.map_or_else(
                            || worker.label.clone(),
                            |folder| format!("{} · {folder}", worker.label),
                        );
                        let details = [worker.runtime.as_deref(), worker.model.as_deref()]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" · ");
                        let elapsed = worker.started_at_ms.map(|started| {
                            let seconds = now.saturating_sub(started).max(0) / 1000;
                            if seconds >= 3600 {
                                format!("{}h", seconds / 3600)
                            } else if seconds >= 60 {
                                format!("{}m", seconds / 60)
                            } else {
                                format!("{seconds}s")
                            }
                        });
                        // In-process subagents all report pid 0, so the pid cannot tell them apart.
                        let row_id = if worker.pid == 0 {
                            format!("chat-subworker-native-{index}")
                        } else {
                            format!("chat-subworker-{}", worker.pid)
                        };
                        workers = workers.child(
                            h_flex()
                                .id(row_id)
                                .test_support()
                                .flex_shrink_0()
                                .items_center()
                                .gap_2()
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Label::new(title).text_xs().truncate())
                                        .when(!details.is_empty(), |el| {
                                            el.child(
                                                Label::new(details)
                                                    .text_xs()
                                                    .text_color(theme::text_muted())
                                                    .truncate(),
                                            )
                                        }),
                                )
                                .when_some(elapsed, |el, elapsed| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(theme::text_muted())
                                            .child(
                                                Label::new(elapsed)
                                                    .text_xs()
                                                    .text_color(theme::text_muted()),
                                            ),
                                    )
                                }),
                        );
                    }
                    steps = steps.child(workers);
                }
                for (msg_idx, message) in confirmed_messages.iter().enumerate().skip(turn_start) {
                    for (block_idx, block) in message.blocks.iter().enumerate() {
                        if let MessageBlock::ToolUse {
                            call_id,
                            name,
                            summary,
                            detail,
                            status,
                            diff,
                            output,
                        } = block
                        {
                            steps = steps.child(self.render_tool_step_block(
                                message,
                                msg_idx,
                                block_idx,
                                call_id,
                                name,
                                summary,
                                detail,
                                *status,
                                diff.as_ref(),
                                output.as_deref(),
                                cx,
                            ));
                        }
                    }
                }
                activity = activity.child(steps);
            }
            live_activity = Some(activity.child(activity_row).pb_2());
        }

        let mut footer = v_flex().w_full().gap_3().children(live_activity);
        let mut has_footer = is_working || self.has_active_subworkers();

        if !is_working
            && let Some(session) = &self.selection.selected_session
            && let Some(notice) = self
                .chat_state
                .turn_notices
                .get(&self.session_key_for(session))
        {
            has_footer = true;
            footer = footer.child(
                div()
                    .id("chat-turn-notice")
                    .test_support()
                    .w_full()
                    .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                    .mx_auto()
                    .px_2()
                    .py_1p5()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(notice.clone()),
            );
        }

        if let Some(session) = &self.selection.selected_session
            && let Some(turns) = self
                .chat_state
                .voice_transcript_receipts
                .get(&(self.active_session_host().to_string(), session.id.clone()))
        {
            has_footer = true;
            footer = footer.child(
                div()
                    .id("voice-transcript-receipt")
                    .test_support()
                    .w_full()
                    .when(!self.settings.shell_fullscreen, |el| el.max_w(px(960.0)))
                    .mx_auto()
                    .px_2()
                    .py_1p5()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(
                        Label::new(format!(
                            "Main chat received voice call transcript ({turns} {})",
                            if *turns == 1 { "turn" } else { "turns" }
                        ))
                        .text_xs()
                        .text_color(theme::text_muted())
                        .truncate(),
                    ),
            );
        }

        let geometry_view = cx.entity().downgrade();
        let pointer_view = geometry_view.clone();
        let geometry = gpui_kit::canvas(
            move |bounds, window, cx| {
                let _ = geometry_view.update(cx, |this, _| {
                    this.chat_state.panel_bounds = bounds;
                    this.chat_state.interaction_window = Some(window.window_handle());
                });
            },
            move |_, _, window, _cx| {
                let view = pointer_view.clone();
                window.on_mouse_event(
                    move |event: &gpui_kit::MouseMoveEvent, phase, window, cx| {
                        if !phase.capture() {
                            return;
                        }
                        let _ = view.update(cx, |this, cx| {
                            if !this.chat_state.drag_armed || this.chat_state.drag_projecting {
                                return;
                            }
                            if event.pressed_button != Some(MouseButton::Left) {
                                this.chat_state.stop_drag_selection();
                                cx.notify();
                                TextSelection::end(window, cx);
                                return;
                            }
                            if !this.chat_state.drag_selecting {
                                // A press in padding still selects once the drag reaches text.
                                // Selected text proves that; a press a button consumed has none.
                                if TextSelection::selected_text(window, cx).is_empty() {
                                    return;
                                }
                                this.chat_state.drag_selecting = true;
                            }
                            this.chat_state.drag_pointer = Some(event.position);
                            this.update_drag_scroll(window, cx);
                            this.defer_drag_selection_projection(window, cx);
                        });
                    },
                );
                let view = pointer_view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if !phase.capture() || event.button != MouseButton::Left {
                        return;
                    }
                    let _ = view.update(cx, |this, cx| {
                        let was_selecting = this.chat_state.drag_selecting;
                        // A plain click changes nothing else, so ask for the frame that puts
                        // the focus back in the composer.
                        if this.chat_state.stop_drag_selection() {
                            cx.notify();
                        }
                        if !was_selecting {
                            return;
                        }
                        TextSelection::end(window, cx);
                        this.show_selection_quote(event.position, window, cx);
                    });
                });
                let view = pointer_view.clone();
                window.on_mouse_event(
                    move |event: &gpui_kit::MouseExitEvent, phase, window, cx| {
                        if !phase.capture() || event.pressed_button == Some(MouseButton::Left) {
                            return;
                        }
                        let _ = view.update(cx, |this, cx| {
                            if this.chat_state.stop_drag_selection() {
                                cx.notify();
                            }
                        });
                        TextSelection::end(window, cx);
                    },
                );
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        let header_view = cx.entity().downgrade();
        // A row: the chat column, then the terminal pane while it is open. The pane stays inside
        // this element because the chat actions here also route keys to the terminal grid.
        let panel = div()
            .flex()
            .image_cache(self.chat_image_cache.clone())
            .id("chat-panel-root")
            .when_some(self.chat_state.focus_handle.as_ref(), |el, fh| {
                el.track_focus(fh)
            })
            .flex_1()
            .h_full()
            .min_w_0()
            .overflow_hidden();
        let panel = self.register_chat_actions(panel, cx).test_support();
        let panel = panel.child(
            v_flex()
                .id("chat-column")
                .test_support()
                .relative()
                .flex_1()
                .h_full()
                .min_w_0()
                .overflow_hidden()
                .child(geometry)
                .child(messages::ChatMessagesPane::new(
                    self.chat_messages.clone(),
                    has_footer.then(|| footer.into_any_element()),
                    cx.entity().downgrade(),
                ))
                .when(
                    self.has_unloaded_older_history()
                        && (self.is_loading_older_history()
                            || f32::from(-self.chat_state.scroll_handle.offset().y).max(0.0)
                                <= 200.0
                            || f32::from(self.chat_state.scroll_handle.max_offset().y) <= 0.0),
                    |el| {
                        let loading = self.is_loading_older_history();
                        el.child(
                            h_flex()
                                .absolute()
                                .top(px(self.chat_state.header_height + 8.0))
                                .left_0()
                                .right_0()
                                .justify_center()
                                .child(
                                    div()
                                        .id("chat-load-older-history")
                                        .role(Role::Button)
                                        .test_support()
                                        .rounded(px(9999.0))
                                        .px_3()
                                        .py_1()
                                        .bg(theme::bg_surface())
                                        .text_xs()
                                        .text_color(theme::text_muted())
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.load_older_history(cx);
                                        }))
                                        .child(if loading {
                                            "Loading older messages…"
                                        } else {
                                            "Load older messages"
                                        }),
                                ),
                        )
                    },
                )
                .child(
                    v_flex()
                        .id("chat-top-overlay")
                        .test_support()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .child(
                            gpui_kit::canvas(
                                move |bounds, _, cx| {
                                    let _ = header_view.update(cx, |this, cx| {
                                        let height = f32::from(bounds.size.height);
                                        if this.chat_state.header_height != height {
                                            this.chat_state.header_height = height;
                                            cx.notify();
                                        }
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0()
                            .size_full(),
                        )
                        .when(self.top_floating_bar_rendered(), |el| {
                            el.child(self.render_top_floating_bar(header_title, cx))
                        })
                        .when_some(self.render_todo_header_and_drawer(cx), |el, todo_ui| {
                            el.child(todo_ui)
                        })
                        .when_some(self.render_find_bar(960.0, cx), |el, bar| el.child(bar)),
                )
                .child(
                    self.render_composer(
                        v_flex()
                            .id("chat-composer-overlay")
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0(),
                        window,
                        cx,
                    )
                    .test_support(),
                )
                .when_some(self.render_selection_quote(cx), |el, pill| el.child(pill))
                .when_some(self.render_message_action_menu(cx), |el, menu| {
                    el.child(menu)
                })
                .when(
                    !self.history.messages.is_empty()
                        && (self.chat_state.scroll.scrolled_up
                            || self.chat_state.scroll.new_messages_while_scrolled_up > 0),
                    |el| {
                        let count = self.chat_state.scroll.new_messages_while_scrolled_up;
                        el.child(
                            div()
                                .id("chat-jump-to-bottom-btn")
                                .tooltip(|window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new("Scroll to bottom")
                                        .build(window, cx)
                                })
                                .role(Role::Button)
                                .test_support()
                                .absolute()
                                .bottom(px(96.0))
                                .right_6()
                                .rounded(RADIUS_CHIP)
                                .bg(theme::bg_surface())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(if count > 0 {
                                    theme::accent_blue()
                                } else {
                                    theme::text_primary()
                                })
                                .hover(|s| s.bg(theme::bg_hover()))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.jump_to_newest(cx)))
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(lucide_icon(icons::ARROW_DOWN, 14.0))
                                .when(count > 0, |el| el.child(format!("{count} new"))),
                        )
                    },
                ),
        );
        panel
            // Slice 5 — built-in terminal pane docks right of the chat column; the pane is
            // mounted only while open, so a closed pane adds no layout node and no PTY.
            .when_some(self.render_terminal_pane(cx), |el, pane| el.child(pane))
    }
}

#[cfg(test)]
#[path = "chat_view_tests.rs"]
mod tests;
