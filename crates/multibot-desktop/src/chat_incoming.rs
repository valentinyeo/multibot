//! Automated messages that arrive in a chat as user turns: other sessions, workers, CI
//! and board-check loops. They render as a quiet collapsed row instead of a user bubble.

use super::*;
use gpui_kit::{Div, FontWeight, Stateful, base::ObservedElement};

const PREVIEW_MAX_CHARS: usize = 90;
pub(super) const ROUTING_FOOTER: &str = "[Multibot cross-session depth ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IncomingKind {
    CrossSession,
    Worker,
    Ci,
    BoardCheck,
    Cli,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IncomingMessage {
    pub kind: IncomingKind,
    pub label: String,
    pub preview: String,
    /// Full text without the envelope and the routing footer.
    pub body: String,
}

/// Tags automation puts at the very start of a message, lowercased.
const TAGS: &[(&str, IncomingKind, &str)] = &[
    ("[worker done]", IncomingKind::Worker, "Worker"),
    ("[worker-done]", IncomingKind::Worker, "Worker"),
    ("[worker alert", IncomingKind::Worker, "Worker alert"),
    ("[release-done]", IncomingKind::Ci, "CI"),
    ("[ci-done]", IncomingKind::Ci, "CI"),
    ("[tests-done]", IncomingKind::Ci, "CI"),
    ("[verify-done]", IncomingKind::Ci, "CI"),
    ("[multibot heartbeat]", IncomingKind::System, "Heartbeat"),
    ("[multibot proactive]", IncomingKind::System, "Proactive"),
];

/// Returns `None` for anything a person typed, so it keeps its normal user bubble.
pub(crate) fn classify_incoming(text: &str) -> Option<IncomingMessage> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("[Message from ") {
        let (sender, body) = rest.split_once("]: ")?;
        let body = strip_routing_footer(body);
        let name = sender
            .strip_suffix(')')
            .and_then(|s| s.rsplit_once(" ("))
            .map_or(sender, |(name, _)| name)
            .trim();
        if name != "CLI" {
            return Some(incoming_message(
                IncomingKind::CrossSession,
                format!("From {name}"),
                body,
                body,
            ));
        }
        if let Some(tagged) = classify_tagged(body) {
            return Some(tagged);
        }
        let (kind, label) =
            if body.starts_with("Work Hypertask Board") || body.starts_with("Work the ") {
                (IncomingKind::BoardCheck, "Board check")
            } else {
                (IncomingKind::Cli, "CLI")
            };
        return Some(incoming_message(kind, label.into(), body, body));
    }
    classify_tagged(strip_routing_footer(text))
}

fn classify_tagged(body: &str) -> Option<IncomingMessage> {
    let head = body.chars().take(24).collect::<String>().to_ascii_lowercase();
    let &(_, kind, label) = TAGS.iter().find(|(tag, ..)| head.starts_with(tag))?;
    let after_tag = body.split_once(']').map_or(body, |(_, rest)| rest);
    Some(incoming_message(kind, label.into(), after_tag, body))
}

fn incoming_message(
    kind: IncomingKind,
    label: String,
    preview: &str,
    body: &str,
) -> IncomingMessage {
    IncomingMessage {
        kind,
        label,
        preview: one_line_preview(preview),
        body: body.trim().to_string(),
    }
}

/// Cuts the trailing `[Multibot cross-session depth N/M; …]` routing note.
fn strip_routing_footer(body: &str) -> &str {
    match body.rfind(ROUTING_FOOTER) {
        Some(start) if body[start..].trim_end().ends_with(']') => body[..start].trim(),
        _ => body.trim(),
    }
}

pub(super) fn one_line_preview(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= PREVIEW_MAX_CHARS {
        return collapsed;
    }
    let mut cut: String = collapsed.chars().take(PREVIEW_MAX_CHARS - 1).collect();
    if let Some(space) = cut.rfind(' ')
        && space > cut.len() * 2 / 3
    {
        cut.truncate(space);
    }
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

impl IncomingKind {
    fn icon(self) -> &'static [u8] {
        match self {
            Self::CrossSession => icons::CORNER_DOWN_LEFT,
            Self::Worker | Self::System => icons::BOT,
            Self::Ci => icons::CHECK_CIRCLE,
            Self::BoardCheck => icons::INBOX,
            Self::Cli => icons::TERMINAL,
        }
    }
}

impl MultibotView {
    fn incoming_key(&self, msg: &ChatMessage, msg_idx: usize) -> String {
        format!("{}:{}", self.tool_chat_key(), tool_cluster_key(msg, msg_idx))
    }

    /// Collapsed one-line row for an automated message; clicking the row shows the full text.
    pub(super) fn render_incoming_message(
        &self,
        msg: &ChatMessage,
        msg_idx: usize,
        incoming: IncomingMessage,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> ObservedElement<Stateful<Div>> {
        let key = self.incoming_key(msg, msg_idx);
        let expanded = self.chat_state.expanded_incoming_messages.contains(&key);
        let toggle = h_flex()
            .id(SharedString::from(format!("incoming-msg-toggle-{msg_idx}")))
            .role(Role::Button)
            .aria_label(format!("{}: {}", incoming.label, incoming.preview))
            .aria_expanded(expanded)
            .test_support()
            .self_start()
            .max_w_full()
            .min_w_0()
            .h(px(30.0))
            .px_3()
            .gap_2()
            .items_center()
            .rounded(RADIUS_CHIP)
            .bg(theme::chip_bg())
            .border_1()
            .border_color(if highlighted {
                theme::accent_blue()
            } else {
                theme::border_subtle()
            })
            .text_xs()
            .text_color(theme::text_muted())
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_hover()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let open = &mut this.chat_state.expanded_incoming_messages;
                if !open.remove(&key) {
                    open.insert(key.clone());
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .child(lucide_icon(incoming.kind.icon(), 14.0)),
            )
            .child(
                div().flex_shrink_0().child(
                    Label::new(incoming.label)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_secondary()),
                ),
            )
            .when(!incoming.preview.is_empty(), |el| {
                el.child(
                    div().flex_1().min_w_0().truncate().child(
                        Label::new(incoming.preview)
                            .text_xs()
                            .text_color(theme::text_muted())
                            .truncate(),
                    ),
                )
            })
            .child(div().flex_shrink_0().child(lucide_icon(
                if expanded {
                    icons::CHEVRON_DOWN
                } else {
                    icons::CHEVRON_RIGHT
                },
                12.0,
            )));
        v_flex()
            .id(SharedString::from(format!("incoming-msg-{msg_idx}")))
            .test_support()
            .w_full()
            .min_w_0()
            .gap_1()
            .child(toggle)
            .when(expanded, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!("incoming-msg-body-{msg_idx}")))
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .px_3()
                        .py_2()
                        .rounded(RADIUS_ROW)
                        .bg(theme::chip_bg())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .text_color(theme::text_secondary())
                        .child(self.render_markdown_with_actions(
                            SharedString::from(format!("incoming-msg-md-{msg_idx}")),
                            incoming.body,
                            msg_idx,
                            cx,
                        )),
                )
            })
    }
}
