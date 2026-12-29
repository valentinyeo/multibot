//! Old short replies to automated pings fold to one quiet row once a newer reply arrives.
//! Every rule leans towards showing the reply: hiding a real answer is worse than one more row.

use super::incoming::{ROUTING_FOOTER, one_line_preview};
use super::*;
use gpui_kit::{Div, Stateful, base::ObservedElement};
use multibot_core::inbox::clean_inbox_preview;

const MAX_UPDATE_CHARS: usize = 360;
const MAX_UPDATE_LINES: usize = 5;
/// Status lines agents end a turn with. They carry long links, so they do not count as length.
const FOOTER_PREFIXES: &[&str] = &["View: [", "Board: [", "Open: "];
/// Lowercase text that marks a problem, or something that waits on the user.
const ATTENTION_WORDS: &[&str] = &[
    "error",
    "fail",
    "blocked",
    "blocker",
    "panic",
    "alert",
    "revert",
    "broken",
    "denied",
    "cannot",
    "can't",
    "couldn't",
    "warning",
    "waiting on you",
    "waiting for you",
];

/// What the message says, without its tool steps. `None` when it says nothing.
fn prose(msg: &ChatMessage) -> Option<String> {
    let parts: Vec<&str> = msg
        .blocks
        .iter()
        .filter_map(|block| match block {
            MessageBlock::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        (!msg.text.trim().is_empty()).then(|| msg.text.clone())
    } else {
        Some(parts.join("\n"))
    }
}

/// True only for user turns that automation sent: the CLI, workers, loops and other sessions.
pub(crate) fn is_background_trigger_message(msg: &ChatMessage) -> bool {
    msg.role == MessageRole::User
        && prose(msg).is_some_and(|text| {
            let text = text.trim_start();
            text.starts_with("[Message from CLI]:")
                || (text.starts_with("[Message from ") && text.contains(ROUTING_FOOTER))
        })
}

fn without_status_footer(text: &str) -> &str {
    let mut text = text.trim();
    while let Some(line) = text.lines().next_back()
        && FOOTER_PREFIXES
            .iter()
            .any(|prefix| line.trim_start().starts_with(prefix))
    {
        text = text[..text.len() - line.len()].trim_end();
    }
    text
}

/// A `?` counts as a question unless it starts the query string of a link.
fn asks_a_question(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let link_start = word.find("://");
        word.match_indices(['?', '？']).any(|(at, mark)| {
            let starts_query = link_start.is_some_and(|start| start < at)
                && word[at + mark.len()..].starts_with(|c: char| c.is_ascii_alphanumeric());
            !starts_query
        })
    })
}

fn needs_attention(text: &str) -> bool {
    let lower = text.to_lowercase().replace('’', "'");
    ATTENTION_WORDS.iter().any(|word| lower.contains(word))
}

fn has_rich_content(msg: &ChatMessage, text: &str) -> bool {
    let rich_block = msg.blocks.iter().any(|block| match block {
        MessageBlock::Text { .. } => false,
        MessageBlock::ToolUse { diff, status, .. } => {
            diff.is_some() || *status == ToolStatus::Error
        }
        MessageBlock::Image { .. } | MessageBlock::QuestionPrompt { .. } => true,
    });
    rich_block
        || ["```", "~~~", "!["].iter().any(|mark| text.contains(mark))
        || text.lines().any(|line| line.trim_start().starts_with('|'))
        || !extract_tables_from_markdown(text).is_empty()
        || !message_image_urls(msg).is_empty()
        || !message_uploaded_files(msg).is_empty()
}

fn is_short_quiet_update(msg: &ChatMessage, text: &str) -> bool {
    let body = without_status_footer(text);
    !msg.id.is_empty()
        && !body.is_empty()
        && body.chars().count() <= MAX_UPDATE_CHARS
        && body.lines().filter(|line| !line.trim().is_empty()).count() <= MAX_UPDATE_LINES
        && !asks_a_question(text)
        && !needs_attention(text)
        && !has_rich_content(msg, text)
}

/// Ids of the replies that may fold. The newest reply never does, nor does any reply that could
/// answer a person: a ping arriving before the agent replied keeps the next replies open too.
pub(crate) fn foldable_background_reply_ids(
    messages: &[ChatMessage],
    find_hit_ids: &HashSet<&str>,
) -> HashSet<String> {
    let mut foldable = HashSet::new();
    let mut superseded_next: Option<&str> = None;
    // Replies above the first ping have an unknown trigger, so they count as human turns.
    let mut answers_person = true;
    let mut replied = true;
    for msg in messages {
        match msg.role {
            MessageRole::User if is_background_trigger_message(msg) => {
                answers_person &= !replied;
            }
            MessageRole::User => {
                answers_person = true;
                replied = false;
            }
            MessageRole::Assistant => {
                let Some(text) = prose(msg) else { continue };
                replied = true;
                foldable.extend(superseded_next.take().map(str::to_string));
                if !answers_person
                    && !find_hit_ids.contains(msg.id.as_str())
                    && is_short_quiet_update(msg, &text)
                {
                    superseded_next = Some(&msg.id);
                }
            }
            MessageRole::System | MessageRole::Tool => {}
        }
    }
    foldable
}

/// The foldable replies of the chat on screen. A hidden acknowledgment can be the newest reply in
/// the transcript, so the newest one the user can see is kept open as well.
pub(super) fn foldable_visible_ids(
    messages: &[ChatMessage],
    visible: &[VisibleMessage<'_>],
    find_matches: &[usize],
) -> HashSet<String> {
    let find_hit_ids = find_matches
        .iter()
        .filter_map(|&idx| visible.get(idx))
        .map(|vis| vis.message.id.as_str())
        .collect();
    let mut foldable = foldable_background_reply_ids(messages, &find_hit_ids);
    if let Some(newest) = visible
        .iter()
        .rev()
        .find(|vis| vis.message.role == MessageRole::Assistant && prose(vis.message).is_some())
    {
        foldable.remove(&newest.message.id);
    }
    foldable
}

pub(crate) fn folded_update_preview(text: &str) -> String {
    text.lines()
        .map(|line| clean_inbox_preview(line.trim_start().trim_start_matches("- ")))
        .find(|line| !line.is_empty())
        .map(|line| one_line_preview(&line))
        .unwrap_or_default()
}

impl MultibotView {
    pub(super) fn render_folded_update(
        &self,
        msg: &ChatMessage,
        vis_idx: usize,
        cx: &mut Context<Self>,
    ) -> ObservedElement<Stateful<Div>> {
        let id = msg.id.clone();
        let label = format!(
            "Background update · {}",
            folded_update_preview(&prose(msg).unwrap_or_default())
        );
        h_flex()
            .id(SharedString::from(format!("folded-bg-update-{vis_idx}")))
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(false)
            .test_support()
            .self_start()
            .max_w_full()
            .min_w_0()
            .h(px(30.0))
            .px_3()
            .gap_2()
            .items_center()
            .rounded(RADIUS_ROW)
            .bg(theme::bg_surface())
            .border_1()
            .border_color(theme::border_subtle())
            .text_xs()
            .text_color(theme::text_muted())
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_hover()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.chat_state.expanded_folded_updates.insert(id.clone());
                cx.notify();
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .child(lucide_icon(icons::CHEVRON_RIGHT, 12.0)),
            )
            .child(
                div().flex_1().min_w_0().truncate().child(
                    Label::new(label)
                        .text_xs()
                        .text_color(theme::text_muted())
                        .truncate(),
                ),
            )
    }

    pub(super) fn render_collapse_update(
        &self,
        msg: &ChatMessage,
        vis_idx: usize,
        cx: &mut Context<Self>,
    ) -> ObservedElement<Stateful<Div>> {
        let id = msg.id.clone();
        h_flex()
            .id(SharedString::from(format!("collapse-bg-update-{vis_idx}")))
            .role(Role::Button)
            .aria_label("Collapse update")
            .aria_expanded(true)
            .test_support()
            .self_start()
            .gap_1()
            .items_center()
            .text_xs()
            .text_color(theme::text_muted())
            .cursor_pointer()
            .hover(|s| s.text_color(theme::text_secondary()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.chat_state.expanded_folded_updates.remove(&id);
                cx.notify();
            }))
            .child(lucide_icon(icons::CHEVRON_DOWN, 12.0))
            .child(
                Label::new("Collapse update")
                    .text_xs()
                    .text_color(theme::text_muted()),
            )
    }
}
