use crate::workspaces::UnreadBoundary;
use multibot_proto::{ChatMessage, MessageRole};

pub const NEAR_BOTTOM_PX: f32 = 48.0;
pub const DOUBLE_G_WINDOW_MS: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PendingScrollTarget {
    #[default]
    None,
    Bottom,
    UnreadDivider(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UnreadVisit {
    #[default]
    Read,
    Unread {
        previous_boundary: Option<UnreadBoundary>,
    },
}

/// Index of the message the `New` divider sits on, i.e. the first one the user has
/// not read yet.
///
/// A saved boundary only places the divider when it falls inside the loaded slice. A
/// long chat loads just its newest tail page, so a chat left unread for a while has a
/// boundary older than every loaded message; the divider then belongs on the newest
/// reply, never near the top of the loaded window.
pub fn find_first_unread_message_idx(
    messages: &[ChatMessage],
    previous_boundary: Option<&UnreadBoundary>,
    was_unread: bool,
) -> Option<usize> {
    let manual = previous_boundary.is_some_and(|boundary| boundary.manual_unread == Some(true));
    if !was_unread && !manual {
        return None;
    }
    if let Some(boundary) = previous_boundary {
        if let Some(id) = &boundary.last_read_assistant_id
            && let Some(i) = messages.iter().position(|msg| msg.id == *id)
        {
            if i + 1 < messages.len() {
                return Some(i + 1);
            }
            // The saved cutoff is the newest loaded message: a read chat ends here,
            // while a manual unread points at the newest reply below it.
            if !manual {
                return None;
            }
            return newest_reply_idx(messages, manual);
        }
        if boundary.last_read_ms > 0
            && let Some(idx) = first_message_after_timestamp(messages, boundary.last_read_ms)
        {
            return Some(idx);
        }
    }
    newest_reply_idx(messages, manual)
}

/// First loaded message newer than the saved read time, or `None` when that time sits
/// outside this slice (every loaded message is newer than it).
fn first_message_after_timestamp(messages: &[ChatMessage], last_read_ms: i64) -> Option<usize> {
    let last_read_idx = messages
        .iter()
        .rposition(|msg| msg.timestamp_ms.is_some_and(|ts| ts <= last_read_ms))?;
    messages
        .iter()
        .enumerate()
        .skip(last_read_idx + 1)
        .find_map(|(i, msg)| {
            msg.timestamp_ms
                .is_some_and(|ts| ts > last_read_ms)
                .then_some(i)
        })
        .or_else(|| (last_read_idx + 1 < messages.len()).then_some(last_read_idx + 1))
}

/// Newest reply in the loaded slice: the first assistant message after the last user
/// turn, else the last assistant message, else (manual unread only) the last message.
fn newest_reply_idx(messages: &[ChatMessage], manual: bool) -> Option<usize> {
    if let Some(last_user) = messages
        .iter()
        .rposition(|msg| msg.role == MessageRole::User)
        && let Some(idx) = messages
            .iter()
            .enumerate()
            .skip(last_user + 1)
            .find_map(|(i, msg)| (msg.role == MessageRole::Assistant).then_some(i))
    {
        return Some(idx);
    }
    if let Some(idx) = messages
        .iter()
        .rposition(|msg| msg.role == MessageRole::Assistant)
    {
        return Some(idx);
    }
    if manual {
        return messages.len().checked_sub(1);
    }
    None
}

#[derive(Debug, Clone)]
pub struct ChatScrollTracker {
    pub follow_bottom: bool,
    pub pending_scroll: PendingScrollTarget,
    pub scrolled_up: bool,
    pub new_messages_while_scrolled_up: usize,
    pub unread_visit: UnreadVisit,
    pub unread_divider_msg_idx: Option<usize>,
    /// Id of the first unread message, so the divider stays on it when history reloads.
    pub unread_divider_msg_id: Option<String>,
    /// Visible row the view still has to align to the top once it is laid out.
    pub divider_scroll_target: Option<usize>,
    /// A `Bottom` request the view has not enforced yet. Until it does, an offset of
    /// `y = 0` is layout, not the user scrolling up.
    pub bottom_scroll_pending: bool,
}

impl Default for ChatScrollTracker {
    fn default() -> Self {
        Self {
            follow_bottom: true,
            pending_scroll: PendingScrollTarget::Bottom,
            scrolled_up: false,
            new_messages_while_scrolled_up: 0,
            unread_visit: UnreadVisit::Read,
            unread_divider_msg_idx: None,
            unread_divider_msg_id: None,
            divider_scroll_target: None,
            bottom_scroll_pending: false,
        }
    }
}

impl ChatScrollTracker {
    /// True while a programmatic scroll is still on its way, so position sampling and
    /// older-page backfill must not read the transient offset as user intent.
    pub fn is_scroll_settling(&self) -> bool {
        self.pending_scroll != PendingScrollTarget::None
            || self.bottom_scroll_pending
            || self.divider_scroll_target.is_some()
            || matches!(self.unread_visit, UnreadVisit::Unread { .. })
    }

    pub fn open_visit(&mut self, unread_visit: UnreadVisit) {
        *self = Self {
            unread_visit,
            ..Self::default()
        };
    }

    pub fn history_loaded(&mut self, messages: &[ChatMessage], cached: bool) {
        if let UnreadVisit::Unread { previous_boundary } = &self.unread_visit {
            let idx = find_first_unread_message_idx(messages, previous_boundary.as_ref(), true);
            let id = idx.and_then(|i| messages.get(i)).map(|msg| msg.id.clone());
            // The same cutoff again (cached tail, then fresh history) keeps the scroll the
            // user already has instead of jumping back to the divider.
            if idx.is_none() || idx != self.unread_divider_msg_idx || id != self.unread_divider_msg_id
            {
                self.pending_scroll = idx
                    .map(PendingScrollTarget::UnreadDivider)
                    .unwrap_or(PendingScrollTarget::Bottom);
                self.follow_bottom = idx.is_none();
            }
            self.unread_divider_msg_idx = idx;
            self.unread_divider_msg_id = id;
            if !cached {
                self.unread_visit = UnreadVisit::Read;
            }
        } else {
            // A reloaded history can shift indices; keep the divider on the same message.
            if let Some(id) = &self.unread_divider_msg_id
                && let Some(idx) = messages.iter().position(|msg| msg.id == *id)
            {
                self.unread_divider_msg_idx = Some(idx);
            }
            if self.follow_bottom {
                self.pending_scroll = PendingScrollTarget::Bottom;
            }
        }
    }

    /// New messages for the open chat. While its first fresh history is still pending
    /// (an unread chat opened from a stale cache), the append is that fresh history and
    /// places the `New` divider; afterwards it only follows the bottom.
    pub fn history_appended(&mut self, messages: &[ChatMessage], added_messages: usize) {
        if matches!(self.unread_visit, UnreadVisit::Unread { .. }) {
            self.history_loaded(messages, false);
        } else {
            self.appended(added_messages);
        }
    }

    pub fn sent_message(&mut self) {
        self.unread_divider_msg_idx = None;
        self.unread_divider_msg_id = None;
        self.jump_to_bottom();
    }

    pub fn jump_to_bottom(&mut self) {
        self.divider_scroll_target = None;
        self.bottom_scroll_pending = false;
        self.unread_visit = UnreadVisit::Read;
        self.follow_bottom = true;
        self.scrolled_up = false;
        self.new_messages_while_scrolled_up = 0;
        self.pending_scroll = PendingScrollTarget::Bottom;
    }

    pub fn sync_position(&mut self, distance_from_bottom: f32) -> bool {
        let scrolled_up = distance_from_bottom > NEAR_BOTTOM_PX;
        let changed = self.scrolled_up != scrolled_up
            || self.follow_bottom == scrolled_up
            || (!scrolled_up && self.new_messages_while_scrolled_up != 0);
        self.scrolled_up = scrolled_up;
        self.follow_bottom = !scrolled_up;
        if !scrolled_up {
            self.new_messages_while_scrolled_up = 0;
        }
        changed
    }

    pub fn appended(&mut self, added_messages: usize) {
        if self.follow_bottom {
            self.pending_scroll = PendingScrollTarget::Bottom;
            self.new_messages_while_scrolled_up = 0;
        } else {
            self.new_messages_while_scrolled_up += added_messages;
        }
    }

    pub fn prepended(&mut self, added_messages: usize) {
        if let Some(i) = &mut self.unread_divider_msg_idx {
            *i += added_messages;
        }
        if let PendingScrollTarget::UnreadDivider(i) = &mut self.pending_scroll {
            *i += added_messages;
        }
        if self.divider_scroll_target.take().is_some()
            && let Some(i) = self.unread_divider_msg_idx
        {
            self.pending_scroll = PendingScrollTarget::UnreadDivider(i);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewestChord {
    first_ms: Option<u64>,
}

impl NewestChord {
    pub fn reset(&mut self) {
        self.first_ms = None;
    }

    pub fn on_char(
        &mut self,
        ch: char,
        composer_text_before: &str,
        now_ms: u64,
        shift_only: bool,
        is_held: bool,
    ) -> bool {
        let first = self.first_ms.take();
        if ch != 'G' || !shift_only || is_held {
            return false;
        }
        if composer_text_before.is_empty() {
            self.first_ms = Some(now_ms);
            return false;
        }
        composer_text_before == "G"
            && first.is_some_and(|start| now_ms.saturating_sub(start) <= DOUBLE_G_WINDOW_MS)
    }

    pub fn on_transcript_g(&mut self, now_ms: u64, is_held: bool) -> bool {
        let first = self.first_ms.take();
        if is_held {
            return false;
        }
        if first.is_some_and(|start| now_ms.saturating_sub(start) <= DOUBLE_G_WINDOW_MS) {
            true
        } else {
            self.first_ms = Some(now_ms);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages() -> Vec<ChatMessage> {
        (0..4)
            .map(|i| ChatMessage {
                id: format!("m{i}"),
                timestamp_ms: Some(i * 100),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn read_chats_open_at_bottom() {
        let messages = messages();
        let boundary = UnreadBoundary {
            last_read_assistant_id: Some("m1".into()),
            ..Default::default()
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), false),
            None
        );
        assert_eq!(find_first_unread_message_idx(&messages, None, false), None);
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Read);
        scroll.history_loaded(&messages, false);
        assert_eq!(scroll.unread_divider_msg_idx, None);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::Bottom);
        assert!(scroll.follow_bottom);
    }

    fn assistant_turn_messages() -> Vec<ChatMessage> {
        use multibot_proto::MessageRole::{Assistant, User};
        [
            ("user1", User),
            ("assistant1", Assistant),
            ("user2", User),
            ("assistant2", Assistant),
            ("assistant3", Assistant),
        ]
        .into_iter()
        .map(|(id, role)| ChatMessage {
            id: id.into(),
            role,
            ..Default::default()
        })
        .collect()
    }

    #[test]
    fn unread_without_a_saved_boundary_starts_at_the_latest_assistant_turn() {
        let messages = assistant_turn_messages();
        assert_eq!(
            find_first_unread_message_idx(&messages, None, true),
            Some(3)
        );
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: None,
        });
        scroll.history_loaded(&messages, true);
        assert_eq!(scroll.unread_divider_msg_idx, Some(3));
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::UnreadDivider(3));
        assert!(!scroll.follow_bottom);
        assert!(matches!(scroll.unread_visit, UnreadVisit::Unread { .. }));
        scroll.history_loaded(&messages, false);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::UnreadDivider(3));
        assert_eq!(scroll.unread_visit, UnreadVisit::Read);
        scroll.pending_scroll = PendingScrollTarget::None;
        scroll.history_loaded(&messages, false);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::None);
        assert_eq!(scroll.unread_divider_msg_idx, Some(3));
    }

    #[test]
    fn returning_unread_chat_starts_after_the_last_read_assistant() {
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: Some(UnreadBoundary {
                last_read_assistant_id: Some("assistant1".into()),
                ..Default::default()
            }),
        });
        scroll.history_loaded(&assistant_turn_messages(), false);
        assert_eq!(scroll.unread_divider_msg_idx, Some(2));
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::UnreadDivider(2));
        assert!(!scroll.follow_bottom);
    }

    #[test]
    fn missing_boundary_falls_back_to_latest_turn_or_last_assistant_without_a_user() {
        let messages = assistant_turn_messages();
        let missing = UnreadBoundary {
            last_read_assistant_id: Some("truncated".into()),
            last_read_ms: 100,
            ..Default::default()
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&missing), true),
            Some(3)
        );
        let assistants: Vec<_> = messages
            .into_iter()
            .filter(|msg| msg.role == MessageRole::Assistant)
            .collect();
        assert_eq!(
            find_first_unread_message_idx(&assistants, None, true),
            Some(2)
        );
        assert_eq!(
            find_first_unread_message_idx(&assistants, None, false),
            None
        );
        assert_eq!(find_first_unread_message_idx(&[], None, true), None);
        let users = vec![ChatMessage {
            role: MessageRole::User,
            ..Default::default()
        }];
        assert_eq!(find_first_unread_message_idx(&users, None, true), None);
    }

    #[test]
    fn unread_id_timestamp_and_manual_boundaries() {
        let messages = messages();
        let boundary = UnreadBoundary {
            last_read_assistant_id: Some("m1".into()),
            ..Default::default()
        };
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: Some(boundary),
        });
        scroll.history_loaded(&messages, true);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::UnreadDivider(2));
        assert!(!scroll.follow_bottom);
        assert!(matches!(scroll.unread_visit, UnreadVisit::Unread { .. }));
        scroll.history_loaded(&messages, false);
        assert_eq!(scroll.unread_visit, UnreadVisit::Read);
        scroll.pending_scroll = PendingScrollTarget::None;
        scroll.history_loaded(&messages, false);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::None);
        assert_eq!(scroll.unread_divider_msg_idx, Some(2));
        let boundary = UnreadBoundary {
            last_read_assistant_id: Some("missing".into()),
            last_read_ms: 100,
            manual_unread: None,
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), true),
            Some(2)
        );
        let boundary = UnreadBoundary {
            manual_unread: Some(true),
            ..Default::default()
        };
        // Manual unread on a multi-message chat lands on the newest reply, never on the
        // first message at the top of the chat.
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), false),
            Some(3)
        );
        assert_eq!(
            find_first_unread_message_idx(&[], Some(&boundary), true),
            None
        );
    }

    #[test]
    fn boundary_at_end_is_read_but_unmatched_timestamp_falls_back_to_latest_assistant() {
        let messages = messages();
        let boundary = UnreadBoundary {
            last_read_assistant_id: Some("m3".into()),
            last_read_ms: 1,
            manual_unread: None,
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), true),
            None
        );
        let manual = UnreadBoundary {
            manual_unread: Some(true),
            ..boundary.clone()
        };
        // A manual unread whose cutoff is already the newest message opens on that
        // newest reply, not on index 0 at the top of the chat.
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&manual), true),
            Some(3)
        );
        let boundary = UnreadBoundary {
            last_read_ms: 300,
            ..Default::default()
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), true),
            Some(3)
        );
        let messages = vec![ChatMessage {
            timestamp_ms: Some(200),
            ..Default::default()
        }];
        let boundary = UnreadBoundary {
            last_read_ms: 100,
            ..Default::default()
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), true),
            Some(0)
        );
    }

    #[test]
    fn append_follows_bottom_but_counts_only_new_messages_when_reading_history() {
        let mut scroll = ChatScrollTracker::default();
        scroll.appended(2);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::Bottom);
        scroll.pending_scroll = PendingScrollTarget::None;
        assert!(scroll.sync_position(49.0));
        scroll.appended(2);
        scroll.appended(0); // A streaming update is not a second message.
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::None);
        assert_eq!(scroll.new_messages_while_scrolled_up, 2);
        assert!(!scroll.sync_position(100.0));
        assert!(scroll.sync_position(48.0));
        assert_eq!(scroll.new_messages_while_scrolled_up, 0);
        scroll.appended(1);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::Bottom);
    }

    #[test]
    fn send_jump_and_switch_reset_scroll_state() {
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: Some(UnreadBoundary {
                manual_unread: Some(true),
                ..Default::default()
            }),
        });
        scroll.history_loaded(&messages(), true);
        scroll.sync_position(200.0);
        scroll.appended(3);
        scroll.sent_message();
        assert_eq!(scroll.unread_divider_msg_idx, None);
        assert_eq!(scroll.unread_visit, UnreadVisit::Read);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::Bottom);
        assert!(scroll.follow_bottom);
        assert!(!scroll.scrolled_up);
        assert_eq!(scroll.new_messages_while_scrolled_up, 0);
        scroll.sync_position(200.0);
        scroll.appended(2);
        scroll.jump_to_bottom();
        assert!(scroll.follow_bottom);
        assert_eq!(scroll.new_messages_while_scrolled_up, 0);
        scroll.sync_position(200.0);
        scroll.appended(2);
        scroll.open_visit(UnreadVisit::Read);
        assert!(scroll.follow_bottom);
        assert!(!scroll.scrolled_up);
        assert_eq!(scroll.new_messages_while_scrolled_up, 0);
    }

    #[test]
    fn jump_to_bottom_overrides_unread_scroll_before_fresh_history_arrives() {
        let mut scroll = ChatScrollTracker::default();
        let messages = assistant_turn_messages();
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: None,
        });
        scroll.history_loaded(&messages, true);
        scroll.jump_to_bottom();
        scroll.history_loaded(&messages, false);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::Bottom);
        assert_eq!(scroll.unread_divider_msg_idx, Some(3));
        assert_eq!(scroll.unread_visit, UnreadVisit::Read);
        assert!(scroll.follow_bottom);
    }

    #[test]
    fn prepending_keeps_the_unread_cutoff_on_the_same_message() {
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: Some(UnreadBoundary {
                last_read_assistant_id: Some("m1".into()),
                ..Default::default()
            }),
        });
        scroll.history_loaded(&messages(), false);
        scroll.prepended(10);
        assert_eq!(scroll.unread_divider_msg_idx, Some(12));
        assert_eq!(
            scroll.pending_scroll,
            PendingScrollTarget::UnreadDivider(12)
        );
    }

    /// The newest tail page of a long chat: every loaded message is newer than a
    /// cutoff left behind while the chat sat idle, and the newest reply closes it.
    fn long_chat_tail() -> Vec<ChatMessage> {
        use multibot_proto::MessageRole::{Assistant, User};
        let mut messages: Vec<ChatMessage> = (0..40)
            .map(|i| ChatMessage {
                id: format!("tail-{i}"),
                role: if i % 2 == 0 { User } else { Assistant },
                timestamp_ms: Some(10_000 + i as i64 * 100),
                ..Default::default()
            })
            .collect();
        messages.push(ChatMessage {
            id: "newest-prompt".into(),
            role: User,
            timestamp_ms: Some(20_000),
            ..Default::default()
        });
        messages.push(ChatMessage {
            id: "newest-reply".into(),
            role: Assistant,
            timestamp_ms: Some(20_100),
            ..Default::default()
        });
        messages
    }

    #[test]
    fn offpage_read_cutoff_lands_on_the_newest_reply() {
        let messages = long_chat_tail();
        let boundary = UnreadBoundary {
            last_read_assistant_id: Some("trimmed-out-of-the-tail".into()),
            last_read_ms: 500,
            manual_unread: Some(false),
        };
        // Landing on index 1 would drop the user above their own latest prompt.
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), true),
            Some(41)
        );
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: Some(boundary),
        });
        scroll.history_loaded(&messages, false);
        assert_eq!(
            scroll.pending_scroll,
            PendingScrollTarget::UnreadDivider(41)
        );
        assert_eq!(scroll.unread_divider_msg_idx, Some(41));
        assert!(!scroll.follow_bottom);
    }

    #[test]
    fn in_window_read_cutoff_still_lands_exactly_after_it() {
        let messages = long_chat_tail();
        let boundary = UnreadBoundary {
            last_read_assistant_id: Some("trimmed-out-of-the-tail".into()),
            last_read_ms: messages[5].timestamp_ms.unwrap(),
            manual_unread: None,
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&boundary), true),
            Some(6)
        );
    }

    #[test]
    fn manual_unread_on_a_long_chat_lands_on_the_newest_reply() {
        let messages = long_chat_tail();
        let cutoff_at_the_end = UnreadBoundary {
            last_read_assistant_id: Some("newest-reply".into()),
            last_read_ms: 20_100,
            manual_unread: Some(true),
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&cutoff_at_the_end), false),
            Some(41)
        );
        let manual = UnreadBoundary {
            manual_unread: Some(true),
            ..Default::default()
        };
        assert_eq!(
            find_first_unread_message_idx(&messages, Some(&manual), false),
            Some(41)
        );
        let users: Vec<ChatMessage> = messages
            .into_iter()
            .filter(|msg| msg.role == MessageRole::User)
            .collect();
        assert_eq!(
            find_first_unread_message_idx(&users, Some(&manual), true),
            Some(users.len() - 1)
        );
    }

    #[test]
    fn bottom_scroll_keeps_the_tracker_settling_until_the_view_enforces_it() {
        let mut scroll = ChatScrollTracker::default();
        scroll.open_visit(UnreadVisit::Read);
        assert!(!scroll.bottom_scroll_pending);
        assert!(scroll.is_scroll_settling());
        scroll.pending_scroll = PendingScrollTarget::None;
        assert!(!scroll.is_scroll_settling());
        scroll.bottom_scroll_pending = true;
        assert!(scroll.is_scroll_settling());
        scroll.bottom_scroll_pending = false;
        scroll.divider_scroll_target = Some(3);
        assert!(scroll.is_scroll_settling());
        scroll.divider_scroll_target = None;
        scroll.open_visit(UnreadVisit::Unread {
            previous_boundary: None,
        });
        assert!(scroll.is_scroll_settling());
        scroll.pending_scroll = PendingScrollTarget::None;
        scroll.unread_visit = UnreadVisit::Read;
        assert!(!scroll.is_scroll_settling());
        scroll.bottom_scroll_pending = true;
        scroll.jump_to_bottom();
        assert!(!scroll.bottom_scroll_pending);
        assert!(scroll.is_scroll_settling());
        scroll.pending_scroll = PendingScrollTarget::None;
        assert!(!scroll.is_scroll_settling());
    }

    #[test]
    fn prepending_rearms_pending_divider_scroll_target_with_shifted_index() {
        let mut scroll = ChatScrollTracker {
            follow_bottom: false,
            pending_scroll: PendingScrollTarget::None,
            unread_divider_msg_idx: Some(5),
            divider_scroll_target: Some(3),
            ..ChatScrollTracker::default()
        };
        scroll.prepended(12);
        assert_eq!(scroll.unread_divider_msg_idx, Some(17));
        assert_eq!(scroll.divider_scroll_target, None);
        assert_eq!(scroll.pending_scroll, PendingScrollTarget::UnreadDivider(17));
    }

    #[test]
    fn shift_gg_preserves_typing_and_handles_transcript_focus() {
        let mut chord = NewestChord::default();
        assert!(!chord.on_char('G', "", 1000, true, false));
        assert!(chord.on_char('G', "G", 1500, true, false));
        assert!(!chord.on_char('G', "", 2000, true, false));
        assert!(!chord.on_char('G', "G", 2501, true, false));
        assert!(!chord.on_char('G', "", 3000, true, false));
        assert!(!chord.on_char('o', "G", 3100, false, false));
        assert!(!chord.on_char('G', "Good", 3200, true, false));
        assert!(!chord.on_char('G', "", 4000, true, false));
        assert!(!chord.on_char('G', "G", 4100, true, true));
        assert!(!chord.on_transcript_g(5000, false));
        assert!(chord.on_transcript_g(5400, false));
        assert!(!chord.on_transcript_g(5500, false));
        chord.reset();
        assert!(!chord.on_transcript_g(5600, false));
        assert!(!chord.on_transcript_g(6200, false));
    }
}
